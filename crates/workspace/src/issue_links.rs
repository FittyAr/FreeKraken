//! Ramas creadas desde una issue (ISS-03): se recuerda por repo qué issue
//! originó cada rama para mostrar un icono de vínculo junto a ella en el
//! panel izquierdo (clic: abrir la issue).

use std::collections::HashMap;

use freekraken_repo_state::Repository;
use gpui::{Context, Entity};
use serde::{Deserialize, Serialize};

use crate::Workspace;

/// Ajuste del repo donde se guardan los vínculos (JSON).
const SETTING: &str = "issue_links";

/// Issue de la que salió una rama.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct IssueLink {
    /// `#12` o `APP-7`.
    pub reference: String,
    pub title: String,
    pub url: String,
}

/// Vínculos de un repo, por rama.
pub(crate) type BranchLinks = HashMap<String, IssueLink>;

impl Workspace {
    fn repo_db_id(&self, repo: &Entity<Repository>) -> Option<i32> {
        self.tabs
            .iter()
            .find(|t| t.repo == *repo)
            .and_then(|t| t.db_id)
    }

    /// Lee los vínculos de `repo` si aún no se leyeron.
    pub(crate) fn ensure_issue_links(&mut self, repo: &Entity<Repository>) {
        let Some(db_id) = self.repo_db_id(repo) else {
            return;
        };
        if self.hosting.issue_links.contains_key(&db_id) {
            return;
        }
        let links: BranchLinks =
            freekraken_db::repo_settings::get(&self.services.db, db_id, SETTING)
                .ok()
                .flatten()
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or_default();
        self.hosting.issue_links.insert(db_id, links);
    }

    /// Issue vinculada a `branch` del repo activo.
    pub(crate) fn branch_issue(&self, branch: &str) -> Option<&IssueLink> {
        let db_id = self.active_tab()?.db_id?;
        self.hosting.issue_links.get(&db_id)?.get(branch)
    }

    /// Recuerda que `branch` de `repo` sale de la issue `link`. Se olvidan
    /// de paso los vínculos de ramas que ya no existen.
    pub(crate) fn link_branch_to_issue(
        &mut self,
        repo: &Entity<Repository>,
        branch: String,
        link: IssueLink,
        cx: &mut Context<Self>,
    ) {
        let Some(db_id) = self.repo_db_id(repo) else {
            return;
        };
        self.ensure_issue_links(repo);
        let existing: Vec<String> = repo
            .read(cx)
            .snapshot()
            .map_or_default(|s| s.refs.branches.iter().map(|b| b.name.clone()).collect());
        let links = self.hosting.issue_links.entry(db_id).or_default();
        links.retain(|name, _| existing.contains(name));
        links.insert(branch, link);
        let text = serde_json::to_string(links).unwrap_or_default();
        if let Err(err) =
            freekraken_db::repo_settings::set(&self.services.db, db_id, SETTING, Some(&text))
        {
            tracing::warn!(%err, "no se pudo guardar el vínculo de la rama con la issue");
        }
        cx.notify();
    }
}
