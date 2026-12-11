//! Gestor de repos y pestañas: abrir arrastrando carpetas (REPO-01), aspecto
//! de los grupos (REPO-03), alias desde la pestaña (REPO-05, TAB-02), mover
//! un repo a la papelera (REPO-06), repos que faltan (REPO-07) y las
//! columnas del grafo guardadas por repo (GRAPH-03).

use std::path::{Path, PathBuf};
use std::rc::Rc;

use freekraken_db::{Database, repo_groups, repo_settings, repositories};
use freekraken_git::RepoReader;
use freekraken_graph_view::{ColumnLayout, GraphView};
use freekraken_i18n::{t, t_with};
use gpui::{AppContext as _, Context, Entity, ExternalPaths, PathPromptOptions, Window};

use crate::Workspace;

/// Guarda la URL del remoto principal (`origin`, o el primero) para poder
/// volver a clonar el repo si su carpeta desaparece. Sin remotos no hace
/// nada (y conserva lo guardado).
pub(crate) fn remember_remote_url(db: &Database, id: i32, reader: &dyn RepoReader) {
    let url = reader.config_string("remote.origin.url").or_else(|| {
        let refs = reader.refs().ok()?;
        refs.remotes.iter().find_map(|r| r.url.clone())
    });
    if let Some(url) = url
        && let Err(err) = repo_settings::set(db, id, repo_settings::REMOTE_URL, Some(&url))
    {
        tracing::warn!(%err, "no se pudo guardar la URL del remoto");
    }
}

/// Carpetas de lo que se soltó en la ventana: las carpetas tal cual y, de
/// un archivo, la carpeta que lo contiene.
pub(crate) fn dropped_folders(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for path in paths {
        let folder = if path.is_dir() {
            path.clone()
        } else {
            match path.parent() {
                Some(parent) => parent.to_path_buf(),
                None => continue,
            }
        };
        if !out.contains(&folder) {
            out.push(folder);
        }
    }
    out
}

impl Workspace {
    // ── Abrir arrastrando (REPO-01) ──────────────────────────────────────

    /// Abre en pestañas las carpetas soltadas sobre la ventana.
    pub(crate) fn open_dropped(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folders = dropped_folders(paths.paths());
        if folders.is_empty() {
            return;
        }
        self.home.open = false;
        self.open_paths(folders, window, cx);
    }

    // ── Columnas del grafo (GRAPH-03) ────────────────────────────────────

    /// Aplica al grafo de una pestaña nueva las columnas guardadas del repo.
    pub(crate) fn load_graph_columns(
        &self,
        graph: &Entity<GraphView>,
        db_id: Option<i32>,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = db_id else { return };
        let db = self.services.db.clone();
        let task = cx.background_spawn(async move {
            repo_settings::get(&db, id, repo_settings::GRAPH_COLUMNS)
        });
        let graph = graph.downgrade();
        cx.spawn(async move |_, cx| {
            let Ok(Some(json)) = task.await else { return };
            let layout = ColumnLayout::from_json(&json);
            let _ = graph.update(cx, |graph, cx| graph.set_column_layout(layout, cx));
        })
        .detach();
    }

    /// Guarda las columnas del grafo del repo `db_id`.
    pub(crate) fn save_graph_columns(
        &self,
        db_id: Option<i32>,
        layout: &ColumnLayout,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = db_id else { return };
        let db = self.services.db.clone();
        let json = (!layout.is_empty()).then(|| layout.to_json());
        cx.background_spawn(async move {
            if let Err(err) =
                repo_settings::set(&db, id, repo_settings::GRAPH_COLUMNS, json.as_deref())
            {
                tracing::warn!(%err, "no se pudieron guardar las columnas del grafo");
            }
        })
        .detach();
    }

    // ── Alias de la pestaña (REPO-05, TAB-02) ────────────────────────────

    /// Pide el alias de la pestaña `ix` (vacío: el nombre de la carpeta).
    /// Es el mismo alias que se ve en el gestor de repos.
    pub(crate) fn prompt_tab_alias(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get(ix) else { return };
        let current = tab.alias.clone().unwrap_or_default();
        self.prompt_text(
            t("tabs.alias_title"),
            tab.repo.read(cx).display_name(),
            current,
            Rc::new(move |this, value, _, cx| this.set_tab_alias(ix, &value, cx)),
            window,
            cx,
        );
    }

    /// Fija (o, vacío, quita) el alias de la pestaña `ix` y de su repo.
    pub fn set_tab_alias(&mut self, ix: usize, alias: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(ix) else {
            return;
        };
        let alias = alias.trim();
        let value = (!alias.is_empty()).then(|| alias.to_owned());
        tab.alias.clone_from(&value);
        let path = tab.repo.read(cx).path().to_path_buf();
        let db_id = tab.db_id;
        self.update_repo(
            move |db| {
                let id = match db_id {
                    Some(id) => id,
                    None => repositories::touch(db, &path)?.id,
                };
                repositories::set_alias(db, id, value.as_deref())
            },
            cx,
        );
        self.save_session(cx);
        cx.notify();
    }

    // ── Grupos del gestor (REPO-03) ──────────────────────────────────────

    /// Sube (`-1`) o baja (`1`) el grupo en el gestor.
    pub fn move_repo_group(&mut self, group: &str, delta: isize, cx: &mut Context<Self>) {
        let group = group.to_owned();
        self.update_repo(move |db| repo_groups::move_group(db, &group, delta), cx);
    }

    /// Pone el grupo `group` en el sitio de `target` (arrastrar y soltar).
    pub fn drop_repo_group(&mut self, group: &str, target: &str, cx: &mut Context<Self>) {
        let (group, target) = (group.to_owned(), target.to_owned());
        self.update_repo(
            move |db| repo_groups::move_group_to(db, &group, &target),
            cx,
        );
    }

    /// Color del grupo (índice de la paleta de carriles) o ninguno.
    pub fn set_repo_group_color(
        &mut self,
        group: &str,
        color: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let group = group.to_owned();
        self.update_repo(
            move |db| repo_groups::update(db, &group, |g| g.color = color),
            cx,
        );
    }

    /// Oculta o vuelve a mostrar el grupo en el gestor.
    pub fn set_repo_group_hidden(&mut self, group: &str, hidden: bool, cx: &mut Context<Self>) {
        let group = group.to_owned();
        self.update_repo(
            move |db| repo_groups::update(db, &group, |g| g.hidden = hidden),
            cx,
        );
    }

    // ── Papelera (REPO-06) ───────────────────────────────────────────────

    /// Quita el repo `id` del gestor y mueve su carpeta a la papelera,
    /// preguntando antes si así está configurado.
    pub(crate) fn trash_repo(
        &mut self,
        id: i32,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = path.file_name().map_or_else(
            || path.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        let then: crate::ref_menu::MenuAction = Rc::new(move |this, window, cx| {
            this.trash_repo_now(id, path.clone(), window, cx);
        });
        if self.settings.general.confirm_trash_repo {
            self.confirm(
                t("home.trash_title"),
                t_with("home.trash_body", &[("name", &name)]),
                t("home.trash_ok"),
                true,
                then,
                window,
                cx,
            );
        } else {
            then(self, window, cx);
        }
    }

    /// Mueve la carpeta del repo a la papelera sin preguntar: cierra antes
    /// sus pestañas y lo quita del gestor.
    pub fn trash_repo_now(
        &mut self,
        id: i32,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trash = self.services.git_trash;
        self.remove_repo_folder(id, path, trash, window, cx);
    }

    /// Borra la carpeta del repo (a la papelera o no) y lo quita del
    /// gestor. Si la papelera falla, ofrece reintentar o borrarla
    /// definitivamente (ERR-01).
    fn remove_repo_folder(
        &mut self,
        id: i32,
        path: PathBuf,
        trash: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = crate::tabs::normalize(&path);
        while let Some(ix) = self
            .tabs
            .iter()
            .position(|tab| crate::tabs::normalize(tab.repo.read(cx).path()) == target)
        {
            self.close_tab(ix, window, cx);
        }
        let db = self.services.db.clone();
        let parent = path
            .parent()
            .map_or_else(|| path.clone(), Path::to_path_buf);
        let git = freekraken_git_cli::GitCli::new(parent);
        let git = if trash { git } else { git.without_trash() };
        let folder = path.clone();
        let task = cx.background_spawn(async move {
            if let Err(err) = git.move_to_trash(&folder) {
                return Err((freekraken_git_cli::trash_failed(&err), err.to_string()));
            }
            repositories::remove(&db, id).map_err(|err| (false, err.to_string()))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Err((true, err)) => {
                        let name = path.file_name().map_or_else(
                            || path.display().to_string(),
                            |n| n.to_string_lossy().into_owned(),
                        );
                        let attempt = |trash: bool| -> crate::ref_menu::MenuAction {
                            let path = path.clone();
                            Rc::new(move |this: &mut Self, window, cx| {
                                this.remove_repo_folder(id, path.clone(), trash, window, cx);
                            })
                        };
                        this.offer_trash_failed(
                            name,
                            err,
                            attempt(true),
                            attempt(false),
                            window,
                            cx,
                        );
                    }
                    Err((false, err)) => crate::view::notify_error(
                        window,
                        t_with("home.trash_failed", &[("error", &err)]),
                        cx,
                    ),
                    Ok(()) => {}
                }
                this.reload_repos(cx);
            });
        })
        .detach();
    }

    // ── Repos que faltan (REPO-07) ───────────────────────────────────────

    /// Pide la carpeta nueva de un repo que se movió y la registra. Repara
    /// después los enlaces de los worktrees (`git worktree repair`), que se
    /// rompen al mover el repo principal o un worktree.
    #[allow(
        clippy::unused_self,
        reason = "método del workspace como el resto de acciones"
    )]
    pub(crate) fn locate_repo(&mut self, id: i32, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(t("home.locate").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Some(mut paths) = freekraken_ui::picked(picked, cx).await else {
                return;
            };
            let Some(path) = paths.pop() else { return };
            let _ = this.update_in(cx, |this, window, cx| {
                this.relocate_repo(id, path, window, cx);
            });
        })
        .detach();
    }

    /// Registra `path` como la carpeta nueva del repo `id` (si es un repo)
    /// y repara sus worktrees.
    pub fn relocate_repo(
        &mut self,
        id: i32,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let db = self.services.db.clone();
        let git_env = self.services.git_env.clone();
        let task = cx.background_spawn(async move {
            let reader = freekraken_repo_state::Repository::open(&path).map_err(|_| {
                t_with(
                    "home.locate_not_repo",
                    &[("path", &path.display().to_string())],
                )
            })?;
            let info = reader.info();
            // La misma forma con la que se abre: si no, al abrirlo saldría
            // otra entrada en la lista.
            let root = crate::tabs::normalize(&info.workdir.unwrap_or(info.git_dir));
            repositories::set_path(&db, id, &root).map_err(|err| err.to_string())?;
            remember_remote_url(&db, id, reader.as_ref());
            // `repair` sin rutas arregla los enlaces desde esta carpeta: los
            // de los worktrees si es el repo principal, o el suyo hacia el
            // principal si es un worktree.
            let git = git_env
                .into_iter()
                .fold(freekraken_git_cli::GitCli::new(&root), |git, (k, v)| {
                    git.with_env(k, v)
                });
            if let Err(err) = git.worktree_repair(&[]) {
                tracing::warn!(%err, "no se pudieron reparar los worktrees");
            }
            Ok::<_, String>(())
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let Err(err) = result {
                    crate::view::notify_error(window, err, cx);
                }
                this.reload_repos(cx);
            });
        })
        .detach();
    }

    /// Repara los enlaces de los worktrees de un repo presente (por ejemplo,
    /// tras mover a mano uno de sus worktrees).
    pub(crate) fn repair_worktrees(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let git_env = self.services.git_env.clone();
        let task = cx.background_spawn(async move {
            let git = git_env
                .into_iter()
                .fold(freekraken_git_cli::GitCli::new(&path), |git, (k, v)| {
                    git.with_env(k, v)
                });
            git.worktree_repair(&[]).map_err(|err| err.to_string())
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(_) => crate::view::notify_info(window, t("home.repaired"), cx),
                    Err(err) => crate::view::notify_error(window, err, cx),
                }
                this.reload_repos(cx);
            });
        })
        .detach();
    }

    /// Abre el diálogo de clonado con la URL guardada del repo que falta y
    /// su carpeta de antes como destino. Si no se conoce la URL (el repo no
    /// se abrió desde que se guarda), el diálogo la pide (REPO-07).
    pub(crate) fn reclone_repo(
        &mut self,
        id: i32,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let db = self.services.db.clone();
        let url = repo_settings::get(&db, id, repo_settings::REMOTE_URL)
            .ok()
            .flatten();
        if url.is_none() {
            crate::view::notify_warning(window, t("home.reclone_no_url"), cx);
        }
        if let Some(parent) = path.parent()
            && let Err(err) =
                freekraken_db::app_state::put(&db, crate::repo_tools::CLONE_PARENT_KEY, &parent)
        {
            tracing::warn!(%err, "no se pudo recordar la carpeta de clonado");
        }
        self.open_clone_dialog_with(url, None, window, cx);
    }

    /// URL guardada para volver a clonar el repo `id` (para tests).
    pub fn saved_remote_url(&self, id: i32) -> Option<String> {
        repo_settings::get(&self.services.db, id, repo_settings::REMOTE_URL)
            .ok()
            .flatten()
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn dropped_files_open_their_folder_once() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::write(repo.join("README.md"), "x").unwrap();
        let folders = dropped_folders(&[repo.clone(), repo.join("README.md"), repo.join("src")]);
        assert_eq!(folders, vec![repo.clone(), repo.join("src")]);
    }
}
