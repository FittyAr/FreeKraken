//! Vigilancia de cambios en el repo (docs/PLAN.md §4.3).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use notify_debouncer_full::notify::RecursiveMode;
use notify_debouncer_full::{DebounceEventResult, Debouncer, RecommendedCache, new_debouncer};

const DEBOUNCE: Duration = Duration::from_millis(150);

/// Qué hay que recargar tras un cambio en disco.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Change {
    /// Solo el árbol de trabajo: basta con recalcular el status.
    WorkingTree,
    /// Refs, HEAD o índice: recarga completa.
    Repository,
}

/// Clasifica una ruta modificada. `None` = se ignora.
pub fn classify(path: &Path, git_dir: &Path, common_dir: &Path) -> Option<Change> {
    let inside_git = |dir: &Path| path.strip_prefix(dir).ok();
    if let Some(rel) = inside_git(git_dir).or_else(|| inside_git(common_dir)) {
        let first = rel.components().next()?.as_os_str().to_str()?;
        let is_lock = path.extension().is_some_and(|e| e == "lock");
        return match first {
            _ if is_lock => None,
            "objects" | "logs" | "hooks" | "info" | "lfs" | "fsmonitor--daemon" => None,
            _ => Some(Change::Repository),
        };
    }
    if path.components().any(|c| c.as_os_str() == ".git") {
        return None;
    }
    Some(Change::WorkingTree)
}

/// Vigila la carpeta `.git` y el árbol de trabajo. Al soltarlo deja de vigilar.
pub struct RepoWatcher {
    _debouncer: Arc<Mutex<FileDebouncer>>,
    /// Hilo que registra el árbol de trabajo.
    watching: Option<std::thread::JoinHandle<()>>,
}

type FileDebouncer = Debouncer<notify_debouncer_full::notify::RecommendedWatcher, RecommendedCache>;

impl std::fmt::Debug for RepoWatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RepoWatcher").finish_non_exhaustive()
    }
}

impl RepoWatcher {
    /// Llama a `on_change` con el cambio más importante de cada ráfaga.
    pub fn spawn(
        workdir: Option<&Path>,
        git_dir: &Path,
        common_dir: &Path,
        on_change: impl Fn(Change) + Send + 'static,
    ) -> notify_debouncer_full::notify::Result<Self> {
        let git: PathBuf = git_dir.to_owned();
        let common: PathBuf = common_dir.to_owned();
        let mut debouncer = new_debouncer(DEBOUNCE, None, move |result: DebounceEventResult| {
            let Ok(events) = result else { return };
            let change = events
                .iter()
                .flat_map(|e| e.paths.iter())
                .filter_map(|p| classify(p, &git, &common))
                .max();
            if let Some(change) = change {
                on_change(change);
            }
        })?;
        debouncer.watch(git_dir, RecursiveMode::Recursive)?;
        if common_dir != git_dir {
            debouncer.watch(common_dir, RecursiveMode::Recursive)?;
        }
        let debouncer = Arc::new(Mutex::new(debouncer));
        let mut watching = None;
        if let Some(workdir) = workdir {
            // Vigilar un árbol recursivamente lo recorre entero: en carpetas
            // enormes tarda segundos, así que se hace en otro hilo. Si el
            // vigilante se suelta antes, se descarta al terminar.
            let workdir = workdir.to_owned();
            let shared = Arc::clone(&debouncer);
            let thread = std::thread::Builder::new()
                .name("watch-workdir".into())
                .spawn(move || {
                    let mut debouncer = shared.lock().unwrap_or_else(PoisonError::into_inner);
                    if let Err(err) = debouncer.watch(&workdir, RecursiveMode::Recursive) {
                        // Árboles enormes pueden agotar los watches del SO:
                        // seguimos vigilando `.git` y refrescamos el status al
                        // recuperar el foco.
                        tracing::warn!(%err, "no se pudo vigilar el árbol de trabajo");
                    }
                })
                .map_err(notify_debouncer_full::notify::Error::io)?;
            watching = Some(thread);
        }
        Ok(Self {
            _debouncer: debouncer,
            watching,
        })
    }

    /// Espera a que el árbol de trabajo quede vigilado.
    pub fn wait_until_watching(&mut self) {
        if let Some(thread) = self.watching.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_paths() {
        let git = Path::new("/r/.git");
        let c = |p: &str| classify(Path::new(p), git, git);
        assert_eq!(c("/r/.git/HEAD"), Some(Change::Repository));
        assert_eq!(c("/r/.git/refs/heads/main"), Some(Change::Repository));
        assert_eq!(c("/r/.git/index"), Some(Change::Repository));
        assert_eq!(c("/r/.git/index.lock"), None);
        assert_eq!(c("/r/.git/objects/ab/cdef"), None);
        assert_eq!(c("/r/src/main.rs"), Some(Change::WorkingTree));
        assert_eq!(c("/r/sub/.git/HEAD"), None);
    }

    #[test]
    fn commits_and_edits_are_reported() {
        use freekraken_test_support::TestRepo;
        use std::sync::mpsc;

        let repo = TestRepo::new();
        repo.commit("a.txt", "1\n", "Base");
        let root = repo.path().canonicalize().unwrap();
        let git = root.join(".git");
        let (tx, rx) = mpsc::channel();
        let mut watcher = RepoWatcher::spawn(Some(&root), &git, &git, move |change| {
            let _ = tx.send(change);
        })
        .unwrap();
        watcher.wait_until_watching();

        let wait_for = |want: Change| {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) {
                if rx.recv_timeout(left) == Ok(want) {
                    return true;
                }
            }
            false
        };

        repo.write("a.txt", "editado\n");
        assert!(wait_for(Change::WorkingTree), "la edición no se detectó");
        repo.commit("a.txt", "2\n", "Otro");
        assert!(wait_for(Change::Repository), "el commit no se detectó");
    }
}
