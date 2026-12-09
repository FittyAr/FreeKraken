//! Implementación de [`RepoReader`] con gitoxide.
//!
//! Guarda un `gix::ThreadSafeRepository` y crea una vista local al hilo en
//! cada llamada, así que se puede compartir entre hilos de fondo.

mod authors;
mod history;
mod notes;
mod search;
mod topo;
mod workdir;
mod worktree;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{PoisonError, RwLock};
use std::time::SystemTime;

use freekraken_git::{
    Blame, Branch, CommitDetail, CommitInfo, FileChange, FileDiff, FileRevision, FileStatus,
    GitError, Head, LogQuery, Oid, Person, RefsSnapshot, Remote, RemoteBranch, RepoInfo,
    RepoReader, Result, Signature, Stash, StatusSummary, Submodule, SubmoduleState, Tag, WipSide,
    WorkingStatus, Worktree, parse_co_authors, split_message,
};
use gix::bstr::ByteSlice as _;

pub use freekraken_git::build_hunks;

/// Bytes de la caché de objetos de cada vista local (acelera el recorrido).
const OBJECT_CACHE_BYTES: usize = 64 * 1024 * 1024;
/// Tamaño a partir del cual un blob se trata como binario sin mirarlo.
const MAX_TEXT_BYTES: u64 = 8 * 1024 * 1024;

/// Repo abierto con gitoxide.
pub struct GixRepo {
    open: RwLock<Open>,
    info: RepoInfo,
}

/// El repo y la huella de los archivos de configuración con los que se
/// abrió: gix los lee una sola vez, así que hay que volver a abrirlo cuando
/// cambian (un remoto o un upstream nuevos, por ejemplo).
#[derive(Clone)]
struct Open {
    repo: gix::ThreadSafeRepository,
    config: ConfigStamp,
}

/// Archivos de configuración con su fecha y tamaño (`None`: no existe).
type ConfigStamp = Vec<(PathBuf, Option<(SystemTime, u64)>)>;

impl Open {
    fn new(repo: gix::Repository) -> Self {
        let mut paths: Vec<PathBuf> = repo
            .config_snapshot()
            .sections()
            .filter_map(|section| section.meta().path.clone())
            .collect();
        // Estos dos pueden crearse más tarde.
        paths.push(repo.common_dir().join("config"));
        paths.push(repo.git_dir().join("config.worktree"));
        paths.sort();
        paths.dedup();
        let config = paths
            .into_iter()
            .map(|path| {
                let stamp = file_stamp(&path);
                (path, stamp)
            })
            .collect();
        Self {
            repo: repo.into_sync(),
            config,
        }
    }

    fn is_current(&self) -> bool {
        self.config
            .iter()
            .all(|(path, stamp)| file_stamp(path) == *stamp)
    }
}

fn file_stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = path.metadata().ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

impl std::fmt::Debug for GixRepo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GixRepo")
            .field("git_dir", &self.info.git_dir)
            .finish_non_exhaustive()
    }
}

impl GixRepo {
    /// Busca el repo que contiene `path` (como `git rev-parse`).
    pub fn discover(path: &Path) -> Result<Self> {
        let repo = gix::discover(path).map_err(|err| classify_open_error(path, &err))?;
        // Un repo de otro dueño que no está en `safe.directory`: gix lo abre
        // con confianza reducida, pero el binario `git` se negaría a operar.
        // En WSL el dueño es un usuario de Linux que Windows nunca reconoce
        // como el actual, y las escrituras las hace el `git` de la
        // distribución, que comprueba el dueño allí: el repo se lee con la
        // confianza reducida (sin la configuración sensible del repo, que
        // las lecturas no necesitan).
        if repo.git_dir_trust() == gix::sec::Trust::Reduced
            && freekraken_git::wsl::on_host(repo.git_dir()).is_none()
        {
            return Err(GitError::SafeDirectory(
                repo.workdir().unwrap_or(repo.git_dir()).to_path_buf(),
            ));
        }
        let info = RepoInfo {
            workdir: repo.workdir().map(host_path),
            git_dir: host_path(repo.git_dir()),
            common_dir: host_path(repo.common_dir()),
            is_bare: repo.is_bare(),
            is_shallow: repo.is_shallow().unwrap_or(false),
        };
        Ok(Self {
            open: RwLock::new(Open::new(repo)),
            info,
        })
    }

    /// Puntas de un recorrido: las pedidas o, si no hay, todas las refs.
    fn log_tips(&self, query: &LogQuery) -> Result<Vec<gix::ObjectId>> {
        let tips = if query.tips.is_empty() {
            self.refs()?.tips()
        } else {
            query.tips.clone()
        };
        tips.into_iter().map(to_gix).collect()
    }

    fn local(&self) -> gix::Repository {
        let open = self
            .open
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let mut repo = open.repo.to_thread_local();
        // Si la configuración está a medio escribir, se sigue con la anterior.
        if !open.is_current() && repo.reload().is_ok() {
            let fresh = Open::new(repo.clone());
            *self.open.write().unwrap_or_else(PoisonError::into_inner) = fresh;
        }
        repo.object_cache_size_if_unset(OBJECT_CACHE_BYTES);
        repo
    }
}

/// Remotos configurados, con su URL y su rama principal.
fn read_remotes(repo: &gix::Repository) -> Vec<Remote> {
    repo.remote_names()
        .into_iter()
        .map(|name| {
            let name: &gix::bstr::BStr = name.as_ref();
            let url = repo.find_remote(name).ok().and_then(|r| {
                r.url(gix::remote::Direction::Fetch)
                    .map(|u| u.to_bstring().to_string())
            });
            let head = format!("refs/remotes/{name}/HEAD");
            let default_branch = repo.find_reference(&head).ok().and_then(|head| {
                let target = head.target().try_name()?.shorten().to_string();
                target.strip_prefix(&format!("{name}/")).map(str::to_owned)
            });
            Remote {
                name: name.to_string(),
                url,
                default_branch,
            }
        })
        .collect()
}

/// Bytes de la anotación de un tag que se guardan: es para leerla al pasar
/// el ratón.
const MAX_TAG_MESSAGE: usize = 600;

/// Anotación del objeto tag `id`, sin la firma.
fn tag_message(repo: &gix::Repository, id: gix::ObjectId) -> Option<String> {
    let tag = repo.find_object(id).ok()?.try_into_tag().ok()?;
    let text = tag.decode().ok()?.message.to_str_lossy().trim().to_owned();
    if text.is_empty() {
        return None;
    }
    let end = text.floor_char_boundary(MAX_TAG_MESSAGE);
    Some(if end < text.len() {
        format!("{}…", &text[..end])
    } else {
        text
    })
}

/// Carpeta de trabajo del repo padre si `workdir` es un submódulo suyo: el
/// repo que contiene la carpeta de encima la registra en su índice como
/// submódulo. `None` si es un repo normal.
pub fn superproject(workdir: &Path) -> Option<PathBuf> {
    let parent = gix::discover(workdir.parent()?).ok()?;
    let parent_dir = parent.workdir()?.to_path_buf();
    let canonical = |p: &Path| dunce::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let relative = canonical(workdir)
        .strip_prefix(canonical(&parent_dir))
        .ok()?
        .to_path_buf();
    let relative = gix::path::into_bstr(relative.as_path()).ok()?.into_owned();
    let relative = gix::path::to_unix_separators_on_windows(relative);
    let index = parent.index_or_empty().ok()?;
    index
        .entry_by_path(relative.as_ref())
        .is_some_and(|e| e.mode == gix::index::entry::Mode::COMMIT)
        .then(|| host_path(&parent_dir))
}

fn classify_open_error(path: &Path, err: &gix::Error) -> GitError {
    let text = err.to_string();
    if text.contains("safe.directory") || text.contains("not owned") {
        GitError::SafeDirectory(path.to_path_buf())
    } else if text.contains("not a git repository")
        || text.contains("Could not find a git repository")
        || text.contains("does not exist")
    {
        GitError::NotARepo(path.to_path_buf())
    } else {
        GitError::backend(err)
    }
}

fn be(err: impl std::error::Error) -> GitError {
    GitError::backend(err)
}

fn to_oid(id: impl AsRef<gix::oid>) -> Oid {
    Oid::from_bytes(id.as_ref().as_bytes()).expect("gix produce ids de 20 o 32 bytes")
}

fn to_gix(oid: Oid) -> Result<gix::ObjectId> {
    gix::ObjectId::try_from(oid.as_bytes()).map_err(be)
}

fn signature(sig: gix::actor::SignatureRef<'_>) -> Signature {
    let time = sig.time().unwrap_or_default();
    Signature {
        name: sig.name.to_str_lossy().trim().to_owned(),
        email: sig.email.to_str_lossy().trim().to_owned(),
        time: time.seconds,
        offset: time.offset,
    }
}

fn commit_info(commit: &gix::Commit<'_>) -> Result<CommitInfo> {
    let decoded = commit.decode().map_err(be)?;
    let message = decoded.message.to_str_lossy();
    let (summary, _) = split_message(&message);
    Ok(CommitInfo {
        oid: to_oid(commit.id),
        parents: decoded.parents().map(to_oid).collect(),
        author: signature(decoded.author().map_err(be)?),
        committer: signature(decoded.committer().map_err(be)?),
        summary: summary.to_owned(),
        co_authors: parse_co_authors(&message),
    })
}

/// Datos de cada commit de `ids`, en el mismo orden.
fn commit_infos(
    repo: &gix::Repository,
    ids: &[gix::ObjectId],
    cancel: &AtomicBool,
) -> Result<Vec<CommitInfo>> {
    let mut out = Vec::with_capacity(ids.len());
    for (n, id) in ids.iter().enumerate() {
        if n % 256 == 0 && cancel.load(Ordering::Relaxed) {
            return Err(GitError::Cancelled);
        }
        let commit = repo
            .find_commit(*id)
            .map_err(|_| GitError::ObjectNotFound(id.to_string()))?;
        out.push(commit_info(&commit)?);
    }
    Ok(out)
}

fn path_of(location: &gix::bstr::BStr) -> PathBuf {
    gix::path::from_bstr(location).map_or_else(
        |_| PathBuf::from(location.to_str_lossy().as_ref()),
        std::borrow::Cow::into_owned,
    )
}

impl RepoReader for GixRepo {
    fn info(&self) -> RepoInfo {
        self.info.clone()
    }

    fn refs(&self) -> Result<RefsSnapshot> {
        let repo = self.local();
        let head = read_head(&repo)?;
        let head_branch = head.branch_name().map(str::to_owned);

        let platform = repo.references().map_err(be)?;

        let mut branches = Vec::new();
        for reference in platform.local_branches().map_err(be)? {
            let mut reference = reference.map_err(be)?;
            let Ok(target) = reference.peel_to_id() else {
                continue;
            };
            let name = reference.name().shorten().to_str_lossy().into_owned();
            let upstream = repo
                .branch_remote_tracking_ref_name(reference.name(), gix::remote::Direction::Fetch)
                .and_then(Result::ok);
            let ahead_behind = upstream.as_ref().and_then(|up| {
                let mut up_ref = repo.find_reference(up.as_ref()).ok()?;
                let up_id = up_ref.peel_to_id().ok()?;
                let counts = repo
                    .ahead_behind_counts(target.detach(), up_id.detach())
                    .ok()?;
                Some((
                    u32::try_from(counts.ahead).unwrap_or(u32::MAX),
                    u32::try_from(counts.behind).unwrap_or(u32::MAX),
                ))
            });
            branches.push(Branch {
                is_head: head_branch.as_deref() == Some(name.as_str()),
                name,
                target: to_oid(target),
                upstream: upstream.map(|u| u.as_ref().shorten().to_str_lossy().into_owned()),
                ahead_behind,
            });
        }

        let mut remote_branches = Vec::new();
        for reference in platform.remote_branches().map_err(be)? {
            let mut reference = reference.map_err(be)?;
            // El nombre, antes de resolverla: al seguir una ref simbólica
            // pasa a ser el de su destino.
            let short = reference.name().shorten().to_str_lossy().into_owned();
            let Some((remote, name)) = short.split_once('/') else {
                continue;
            };
            // `origin/HEAD` solo dice cuál es la rama principal.
            if name == "HEAD" {
                continue;
            }
            let Ok(target) = reference.peel_to_id() else {
                continue;
            };
            remote_branches.push(RemoteBranch {
                remote: remote.to_owned(),
                name: name.to_owned(),
                target: to_oid(target),
            });
        }

        let mut tags = Vec::new();
        for reference in platform.tags().map_err(be)? {
            let mut reference = reference.map_err(be)?;
            let direct = reference.try_id().map(gix::Id::detach);
            let Ok(commit) = reference.peel_to_commit() else {
                continue;
            };
            tags.push(Tag {
                name: reference.name().shorten().to_str_lossy().into_owned(),
                target: to_oid(commit.id),
                annotated: direct.is_some_and(|d| d != commit.id),
                message: direct
                    .filter(|d| *d != commit.id)
                    .and_then(|d| tag_message(&repo, d)),
            });
        }

        let remotes = read_remotes(&repo);

        Ok(RefsSnapshot {
            head,
            branches,
            remote_branches,
            tags,
            stashes: read_stashes(&repo),
            remotes,
            worktrees: read_worktrees(&repo, &self.info),
            submodules: read_submodules(&repo),
            extra: notes::read_extra(&repo),
        })
    }

    fn log(&self, query: &LogQuery, cancel: &AtomicBool) -> Result<Vec<CommitInfo>> {
        let repo = self.local();
        let tips = self.log_tips(query)?;
        let limit = query.limit.unwrap_or(usize::MAX);
        let ids = topo::topo_order(&repo, &tips, limit, cancel)?;
        commit_infos(&repo, &ids, cancel)
    }

    fn log_quick(&self, query: &LogQuery, cancel: &AtomicBool) -> Result<(Vec<CommitInfo>, bool)> {
        let repo = self.local();
        let tips = self.log_tips(query)?;
        match query.limit {
            Some(limit) if topo::prefers_date_window(&repo, &tips) => {
                match topo::date_window(&repo, &tips, limit, cancel)? {
                    Some(ids) => Ok((commit_infos(&repo, &ids, cancel)?, false)),
                    // El historial cabe entero: el orden exacto cuesta lo mismo.
                    None => Ok((self.log(query, cancel)?, true)),
                }
            }
            _ => Ok((self.log(query, cancel)?, true)),
        }
    }

    fn commit_detail(&self, oid: Oid) -> Result<CommitDetail> {
        let repo = self.local();
        let commit = repo
            .find_commit(to_gix(oid)?)
            .map_err(|_| GitError::ObjectNotFound(oid.to_string()))?;
        let info = commit_info(&commit)?;
        let message = commit.message_raw_sloppy().to_str_lossy().into_owned();
        let (_, body) = split_message(&message);
        let files = changed_files(&repo, &commit)?;
        Ok(CommitDetail {
            body: body.to_owned(),
            info,
            files,
            notes: notes::notes_of(&repo, oid),
        })
    }

    fn commit_file_diff(&self, oid: Oid, path: &Path, context: u32) -> Result<FileDiff> {
        let repo = self.local();
        let commit = find_commit(&repo, oid)?;
        let changes = tree_changes(&repo, &commit)?;
        file_diff(&repo, &changes, path, context)
    }

    fn compare(&self, base: Oid, target: Oid) -> Result<Vec<FileChange>> {
        let repo = self.local();
        if target.is_zero() {
            return workdir::compare(&repo, base);
        }
        let changes = compare_changes(&repo, base, target)?;
        summarize_changes(&repo, &changes)
    }

    fn compare_file_diff(
        &self,
        base: Oid,
        target: Oid,
        path: &Path,
        context: u32,
    ) -> Result<FileDiff> {
        let repo = self.local();
        if target.is_zero() {
            return workdir::file_diff(&repo, base, path, context);
        }
        let changes = compare_changes(&repo, base, target)?;
        file_diff(&repo, &changes, path, context)
    }

    fn blob(&self, id: Oid, max_bytes: u64) -> Result<Option<Vec<u8>>> {
        let repo = self.local();
        let id = to_gix(id)?;
        let header = repo
            .find_header(id)
            .map_err(|_| GitError::ObjectNotFound(id.to_string()))?;
        if header.kind() != gix::object::Kind::Blob || header.size() > max_bytes {
            return Ok(None);
        }
        Ok(Some(repo.find_blob(id).map_err(be)?.take_data()))
    }

    fn file_history(
        &self,
        start: Oid,
        path: &Path,
        cancel: &AtomicBool,
    ) -> Result<Vec<FileRevision>> {
        history::file_history(&self.local(), to_gix(start)?, path, cancel)
    }

    fn blame(&self, commit: Oid, path: &Path) -> Result<Blame> {
        history::blame(&self.local(), to_gix(commit)?, path)
    }

    fn authors(&self, limit: usize, cancel: &AtomicBool) -> Result<Vec<Person>> {
        let tips = self
            .refs()?
            .tips()
            .into_iter()
            .map(to_gix)
            .collect::<Result<Vec<_>>>()?;
        authors::authors(&self.local(), tips, limit, cancel)
    }

    fn user_email(&self) -> Option<String> {
        search::user_email(&self.local())
    }

    fn search_commits(
        &self,
        oids: &[Oid],
        query: &freekraken_git::DeepQuery,
        cancel: &AtomicBool,
    ) -> Result<Vec<Oid>> {
        search::search_commits(&self.local(), oids, query, cancel)
    }

    fn has_commit_graph(&self) -> bool {
        topo::commit_graph(&self.local()).is_some()
    }

    fn tree_paths(&self, commit: Oid) -> Result<Vec<PathBuf>> {
        search::tree_paths(&self.local(), commit)
    }

    fn status(&self, cancel: &AtomicBool) -> Result<StatusSummary> {
        use gix::status::index_worktree::iter::Summary;

        let repo = self.local();
        let mut summary = StatusSummary::default();
        if repo.workdir().is_none() {
            return Ok(summary);
        }
        let iter = repo
            .status(gix::progress::Discard)
            .map_err(be)?
            .untracked_files(gix::status::UntrackedFiles::Files)
            .into_iter(Vec::new())
            .map_err(be)?;
        for (n, item) in iter.enumerate() {
            if n % 512 == 0 && cancel.load(Ordering::Relaxed) {
                return Err(GitError::Cancelled);
            }
            match item.map_err(be)? {
                gix::status::Item::TreeIndex(_) => summary.staged += 1,
                gix::status::Item::IndexWorktree(item) => match item.summary() {
                    Some(Summary::Added) => summary.untracked += 1,
                    Some(Summary::Conflict) => summary.conflicted += 1,
                    Some(_) => summary.unstaged += 1,
                    None => {}
                },
            }
        }
        Ok(summary)
    }

    fn working_status(&self, cancel: &AtomicBool) -> Result<WorkingStatus> {
        worktree::working_status(&self.local(), cancel)
    }

    fn wip_file_diff(&self, path: &Path, side: WipSide, context: u32) -> Result<FileDiff> {
        worktree::wip_file_diff(&self.local(), path, side, context)
    }

    fn ahead_behind(&self, a: Oid, b: Oid) -> Result<(u32, u32)> {
        let counts = self
            .local()
            .ahead_behind_counts(to_gix(a)?, to_gix(b)?)
            .map_err(be)?;
        Ok((
            u32::try_from(counts.ahead).unwrap_or(u32::MAX),
            u32::try_from(counts.behind).unwrap_or(u32::MAX),
        ))
    }

    fn submodule_state(&self, path: &Path) -> Result<Option<SubmoduleState>> {
        let Some(workdir) = self.local().workdir().map(Path::to_path_buf) else {
            return Ok(None);
        };
        let dir = workdir.join(path);
        // Sin `.git` dentro, el submódulo no está inicializado.
        if !dir.join(".git").exists() {
            return Ok(None);
        }
        let sub = GixRepo::discover(&dir)?;
        let head = sub.refs()?.head.oid();
        let changes = sub.status(&AtomicBool::new(false))?;
        Ok(Some(SubmoduleState { head, changes }))
    }

    fn config_string(&self, key: &str) -> Option<String> {
        let repo = self.local();
        let value = repo.config_snapshot().string(key)?;
        Some(value.to_str_lossy().into_owned())
    }
}

fn read_head(repo: &gix::Repository) -> Result<Head> {
    let head = repo.head().map_err(be)?;
    let id = head.id().map(to_oid);
    Ok(match head.referent_name() {
        Some(name) => Head::Branch {
            name: name.shorten().to_str_lossy().into_owned(),
            oid: id,
        },
        None => Head::Detached(id.ok_or_else(|| GitError::Backend("HEAD sin destino".into()))?),
    })
}

fn read_stashes(repo: &gix::Repository) -> Vec<Stash> {
    let Ok(Some(reference)) = repo.try_find_reference("refs/stash") else {
        return Vec::new();
    };
    let mut platform = reference.log_iter();
    let Ok(Some(lines)) = platform.rev() else {
        return Vec::new();
    };
    lines
        .filter_map(Result::ok)
        .enumerate()
        .filter_map(|(index, line)| {
            let oid = to_oid(line.new_oid);
            let commit = repo.find_commit(to_gix(oid).ok()?).ok()?;
            let base = commit.parent_ids().next().map(to_oid)?;
            Some(Stash {
                index,
                message: line.message.to_str_lossy().into_owned(),
                oid,
                base,
                time: line.signature.time.seconds,
            })
        })
        .collect()
}

fn read_worktrees(repo: &gix::Repository, info: &RepoInfo) -> Vec<Worktree> {
    let mut out = Vec::new();
    if let Ok(main) = repo.main_repo()
        && let Some(path) = main.workdir()
    {
        let head = read_head(&main).ok();
        out.push(Worktree {
            path: host_path(path),
            branch: head
                .as_ref()
                .and_then(|h| h.branch_name().map(str::to_owned)),
            head: head.and_then(|h| h.oid()),
            is_main: true,
            locked: false,
        });
    }
    if let Ok(proxies) = repo.worktrees() {
        for proxy in proxies {
            let locked = proxy.is_locked();
            let Ok(path) = proxy.base().map(|p| host_path(&p)) else {
                continue;
            };
            let wt_repo = proxy.into_repo_with_possibly_inaccessible_worktree().ok();
            let head = wt_repo.as_ref().and_then(|r| read_head(r).ok());
            out.push(Worktree {
                path,
                branch: head
                    .as_ref()
                    .and_then(|h| h.branch_name().map(str::to_owned)),
                head: head.and_then(|h| h.oid()),
                is_main: false,
                locked,
            });
        }
    }
    if out.len() == 1 && info.workdir.as_deref() == Some(out[0].path.as_path()) {
        // Un único worktree (el principal) no aporta nada en el panel.
        out.clear();
    }
    out
}

/// Ruta de un repo o worktree dentro de WSL con su forma de Windows. Los
/// worktrees enlazados guardan su `gitdir` como ruta absoluta de Linux, y gix
/// la une a la carpeta `\\wsl.localhost\<distro>` mezclando las barras (o
/// la deja en `\mnt\c` si el worktree está en una unidad de Windows).
fn host_path(path: &Path) -> PathBuf {
    match freekraken_git::wsl::on_host(path) {
        Some(wsl) => freekraken_git::wsl::windows_path(&wsl.distro, &wsl.linux),
        None => path.to_path_buf(),
    }
}

fn read_submodules(repo: &gix::Repository) -> Vec<Submodule> {
    let Ok(Some(modules)) = repo.submodules() else {
        return Vec::new();
    };
    modules
        .filter_map(|sm| {
            Some(Submodule {
                name: sm.name().to_str_lossy().into_owned(),
                path: path_of(sm.path().ok()?.as_ref()),
                url: sm.url().ok().map(|u| u.to_bstring().to_string()),
                head: sm.head_id().ok().flatten().map(to_oid),
            })
        })
        .collect()
}

fn find_commit(repo: &gix::Repository, oid: Oid) -> Result<gix::Commit<'_>> {
    repo.find_commit(to_gix(oid)?)
        .map_err(|_| GitError::ObjectNotFound(oid.to_string()))
}

/// Cambios de un commit respecto a su primer padre (o al árbol vacío).
fn tree_changes(
    repo: &gix::Repository,
    commit: &gix::Commit<'_>,
) -> Result<Vec<gix::object::tree::diff::ChangeDetached>> {
    let new_tree = commit.tree().map_err(be)?;
    let old_tree = match commit.parent_ids().next() {
        Some(parent) => Some(
            parent
                .object()
                .map_err(be)?
                .into_commit()
                .tree()
                .map_err(be)?,
        ),
        None => None,
    };
    diff_trees(repo, old_tree.as_ref(), &new_tree)
}

/// Cambios entre los árboles de dos commits cualesquiera.
fn compare_changes(
    repo: &gix::Repository,
    base: Oid,
    target: Oid,
) -> Result<Vec<gix::object::tree::diff::ChangeDetached>> {
    let old_tree = find_commit(repo, base)?.tree().map_err(be)?;
    let new_tree = find_commit(repo, target)?.tree().map_err(be)?;
    diff_trees(repo, Some(&old_tree), &new_tree)
}

fn diff_trees(
    repo: &gix::Repository,
    old: Option<&gix::Tree<'_>>,
    new: &gix::Tree<'_>,
) -> Result<Vec<gix::object::tree::diff::ChangeDetached>> {
    let mut changes = repo.diff_tree_to_tree(old, Some(new), None).map_err(be)?;
    changes.retain(|c| !c.entry_mode().is_tree());
    Ok(changes)
}

/// Diff completo de `path` dentro de una lista de cambios.
fn file_diff(
    repo: &gix::Repository,
    changes: &[gix::object::tree::diff::ChangeDetached],
    path: &Path,
    context: u32,
) -> Result<FileDiff> {
    let change = changes
        .iter()
        .find(|c| path_of(c.location()) == path)
        .ok_or_else(|| GitError::ObjectNotFound(path.display().to_string()))?;
    let (status, old_path, old_id, new_id) = describe_change(change);
    let (old_gitlink, new_gitlink) = gitlink_sides(change);
    let old = load_side(repo, old_id, old_gitlink)?;
    let new = load_side(repo, new_id, new_gitlink)?;
    let too_large = old.too_large() || new.too_large();
    let binary = !too_large && (old.is_binary() || new.is_binary());
    let text = if binary || too_large {
        TextHunks::EMPTY
    } else {
        TextHunks::new(&old, &new, context)
    };
    Ok(FileDiff {
        submodule: old_gitlink || new_gitlink,
        encoding: text.encoding,
        crlf: text.crlf,
        path: path.to_path_buf(),
        old_path,
        status,
        binary,
        too_large,
        old_size: old.size(),
        new_size: new.size(),
        old_blob: old_id.filter(|id| !id.is_null()).map(to_oid),
        new_blob: new_id.filter(|id| !id.is_null()).map(to_oid),
        hunks: text.hunks,
    })
}

/// Si cada lado de un cambio (antes, después) es un submódulo: su id es un
/// commit de otro repo, que aquí no existe.
fn gitlink_sides(change: &gix::object::tree::diff::ChangeDetached) -> (bool, bool) {
    use gix::object::tree::diff::ChangeDetached as C;
    match change {
        C::Addition { entry_mode, .. } => (false, entry_mode.is_commit()),
        C::Deletion { entry_mode, .. } => (entry_mode.is_commit(), false),
        C::Modification {
            previous_entry_mode,
            entry_mode,
            ..
        } => (previous_entry_mode.is_commit(), entry_mode.is_commit()),
        C::Rewrite {
            source_entry_mode,
            entry_mode,
            ..
        } => (source_entry_mode.is_commit(), entry_mode.is_commit()),
    }
}

/// Estado, ruta anterior y blobs antes y después de un cambio.
fn describe_change(
    change: &gix::object::tree::diff::ChangeDetached,
) -> (
    FileStatus,
    Option<PathBuf>,
    Option<gix::ObjectId>,
    Option<gix::ObjectId>,
) {
    use gix::object::tree::diff::ChangeDetached as C;
    match change {
        C::Addition { id, .. } => (FileStatus::Added, None, None, Some(*id)),
        C::Deletion { id, .. } => (FileStatus::Deleted, None, Some(*id), None),
        C::Modification {
            previous_entry_mode,
            previous_id,
            entry_mode,
            id,
            ..
        } => {
            let status = if previous_entry_mode.kind() == entry_mode.kind() {
                FileStatus::Modified
            } else {
                FileStatus::TypeChange
            };
            (status, None, Some(*previous_id), Some(*id))
        }
        C::Rewrite {
            source_location,
            source_id,
            id,
            copy,
            ..
        } => (
            if *copy {
                FileStatus::Copied
            } else {
                FileStatus::Renamed
            },
            Some(path_of(source_location.as_ref())),
            Some(*source_id),
            Some(*id),
        ),
    }
}

/// Contenido de un lado de un cambio.
enum Side {
    /// No existe (archivo añadido o borrado).
    Missing,
    Data(Vec<u8>),
    /// Supera [`MAX_TEXT_BYTES`]: no se carga.
    TooLarge(u64),
    /// No es un blob (submódulo).
    Other,
}

impl Side {
    fn too_large(&self) -> bool {
        matches!(self, Side::TooLarge(_))
    }

    fn is_binary(&self) -> bool {
        match self {
            Side::Data(data) => is_binary(data),
            Side::Other => true,
            Side::Missing | Side::TooLarge(_) => false,
        }
    }

    fn size(&self) -> u64 {
        match self {
            Side::Data(data) => data.len() as u64,
            Side::TooLarge(size) => *size,
            Side::Missing | Side::Other => 0,
        }
    }

    fn bytes(&self) -> &[u8] {
        match self {
            Side::Data(data) => data,
            _ => &[],
        }
    }

    fn text(&self) -> std::borrow::Cow<'_, str> {
        match self {
            Side::Data(data) => String::from_utf8_lossy(data),
            _ => std::borrow::Cow::Borrowed(""),
        }
    }
}

/// Hunks de dos lados de texto, decodificados (UTF-8 o, si no lo son, la
/// codificación heredada más probable), con esa codificación y si las
/// líneas terminan en `\r\n`.
struct TextHunks {
    hunks: Vec<freekraken_git::Hunk>,
    encoding: Option<&'static freekraken_git::TextEncoding>,
    crlf: bool,
}

impl TextHunks {
    const EMPTY: Self = Self {
        hunks: Vec::new(),
        encoding: None,
        crlf: false,
    };

    fn new(old: &Side, new: &Side, context: u32) -> Self {
        let sides = freekraken_git::decode_sides(old.bytes(), new.bytes());
        Self {
            hunks: build_hunks(&sides.old, &sides.new, context),
            encoding: sides.encoding,
            crlf: sides.crlf,
        }
    }
}

/// Contenido del lado `id`. Un submódulo (`gitlink`) no se busca: su
/// commit no está en este repo.
fn load_side(repo: &gix::Repository, id: Option<gix::ObjectId>, gitlink: bool) -> Result<Side> {
    let Some(id) = id.filter(|id| !id.is_null()) else {
        return Ok(Side::Missing);
    };
    if gitlink {
        return Ok(Side::Other);
    }
    let header = repo.find_header(id).map_err(be)?;
    if header.kind() != gix::object::Kind::Blob {
        return Ok(Side::Other);
    }
    if header.size() > MAX_TEXT_BYTES {
        return Ok(Side::TooLarge(header.size()));
    }
    Ok(Side::Data(repo.find_blob(id).map_err(be)?.take_data()))
}

/// Heurística de Git: un NUL en los primeros 8000 bytes indica binario.
fn is_binary(data: &[u8]) -> bool {
    data[..data.len().min(8000)].contains(&0)
}

fn changed_files(repo: &gix::Repository, commit: &gix::Commit<'_>) -> Result<Vec<FileChange>> {
    summarize_changes(repo, &tree_changes(repo, commit)?)
}

/// Lista de archivos con líneas añadidas y borradas.
fn summarize_changes(
    repo: &gix::Repository,
    changes: &[gix::object::tree::diff::ChangeDetached],
) -> Result<Vec<FileChange>> {
    let mut files = Vec::with_capacity(changes.len());
    for change in changes {
        let (status, old_path, old_id, new_id) = describe_change(change);
        let (old_gitlink, new_gitlink) = gitlink_sides(change);
        let old = load_side(repo, old_id, old_gitlink)?;
        let new = load_side(repo, new_id, new_gitlink)?;
        // Los archivos enormes se listan como binarios: sin contar líneas.
        let binary = old.is_binary() || new.is_binary() || old.too_large() || new.too_large();
        let (additions, deletions) = if binary {
            (0, 0)
        } else {
            freekraken_git::count_changes(&old.text(), &new.text())
        };
        files.push(FileChange {
            path: path_of(change.location()),
            old_path,
            status,
            additions,
            deletions,
            binary,
        });
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

#[cfg(test)]
#[allow(clippy::format_collect, reason = "datos de prueba legibles")]
mod tests;
