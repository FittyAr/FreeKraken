//! Borradores del mensaje de commit por repo y rama (COMMIT-11).
//!
//! Lo que se escribe en la caja de commit se guarda en la base local con la
//! ruta del repo y la rama. Al volver a abrir el repo o al regresar a la
//! rama, el mensaje vuelve a la caja (con sus co-autores). Al commitear, el
//! borrador se borra. Mientras se enmienda no se guarda nada: el mensaje es
//! el del commit que se enmienda.

use freekraken_repo_state::Repository;
use gpui::{App, Context, Entity, Window};

use crate::Workspace;

/// Clave del borrador de `branch` en el repo de `path`.
fn draft_key(path: &std::path::Path, branch: &str) -> String {
    format!("commit-draft:{}:{branch}", path.display())
}

/// Rama actual del repo, si hay una (sin HEAD separado).
fn current_branch(repo: &Repository) -> Option<String> {
    repo.snapshot()
        .and_then(|s| s.refs.head.branch_name().map(ToOwned::to_owned))
}

impl Workspace {
    /// Guarda (o borra, si la caja está vacía) el borrador de la rama
    /// actual de `repo`.
    pub(crate) fn save_commit_draft(&mut self, repo: &Entity<Repository>, cx: &App) {
        let Some(tab) = self.tabs.iter().find(|t| t.repo == *repo) else {
            return;
        };
        let commit = &tab.commit;
        if commit.amend {
            return;
        }
        let repo = repo.read(cx);
        let Some(branch) = current_branch(repo) else {
            return;
        };
        // Solo se guarda en la rama cuyo borrador ya se cargó: al cambiar de
        // rama, el texto de la caja es todavía el de la anterior.
        if commit.draft_branch.as_deref() != Some(branch.as_str()) {
            return;
        }
        let key = draft_key(repo.path(), &branch);
        let db = &self.services.db;
        let result = if commit.is_untouched(cx) && commit.co_authors.people.is_empty() {
            freekraken_db::app_state::remove(db, &key)
        } else {
            freekraken_db::app_state::put(db, &key, &commit.full_message(cx))
        };
        if let Err(err) = result {
            tracing::debug!(%err, "no se pudo guardar el borrador del commit");
        }
    }

    /// Borra el borrador de la rama actual (tras commitear).
    pub(crate) fn clear_commit_draft(&mut self, repo: &Entity<Repository>, cx: &App) {
        let repo = repo.read(cx);
        if let Some(branch) = current_branch(repo) {
            let key = draft_key(repo.path(), &branch);
            if let Err(err) = freekraken_db::app_state::remove(&self.services.db, &key) {
                tracing::debug!(%err, "no se pudo borrar el borrador del commit");
            }
        }
    }

    /// Al abrir el repo o cambiar de rama: pone en la caja el borrador de la
    /// rama nueva o, si no tiene, la deja como tras un commit (vacía o con
    /// la plantilla). La primera vez, un mensaje ya escrito se respeta.
    pub(crate) fn sync_commit_draft(
        &mut self,
        repo: &Entity<Repository>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (path, branch) = {
            let r = repo.read(cx);
            (r.path().to_path_buf(), current_branch(r))
        };
        let db = self.services.db.clone();
        let Some(tab) = self.tabs.iter_mut().find(|t| t.repo == *repo) else {
            return;
        };
        let commit = &mut tab.commit;
        if commit.draft_branch == branch || commit.amend {
            return;
        }
        let first = commit.draft_branch.is_none();
        commit.draft_branch.clone_from(&branch);
        let Some(branch) = branch else { return };
        let draft: Option<String> = freekraken_db::app_state::get(&db, &draft_key(&path, &branch))
            .ok()
            .flatten();
        match draft {
            Some(message) if !first || commit.is_untouched(cx) => {
                commit.load_message(&message, window, cx);
            }
            None if !first => commit.reset(window, cx),
            _ => {}
        }
        cx.notify();
    }
}
