//! Operaciones avanzadas: merge, rebase (también interactivo), cherry-pick,
//! revert, conflictos, parches, worktrees, submódulos, clonar e iniciar.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use freekraken_git::{ConflictInfo, ConflictKind, ConflictStage, GitError, Oid, Result};

use crate::progress::Progress;
use crate::runner::{CmdOutput, GitCli};

/// Operación de varios pasos que puede quedar a medias por conflictos.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sequence {
    Merge,
    Rebase,
    CherryPick,
    Revert,
    /// `git am` aplicando parches.
    ApplyMailbox,
}

impl Sequence {
    fn command(self) -> &'static str {
        match self {
            Sequence::Merge => "merge",
            Sequence::Rebase => "rebase",
            Sequence::CherryPick => "cherry-pick",
            Sequence::Revert => "revert",
            Sequence::ApplyMailbox => "am",
        }
    }
}

/// Qué hacer con un commit en el rebase interactivo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RebaseAction {
    Pick,
    /// Cambiar el mensaje.
    Reword,
    /// Unir al anterior juntando los mensajes.
    Squash,
    /// Unir al anterior descartando su mensaje.
    Fixup,
    Drop,
    /// Detenerse tras aplicarlo para cambiar el árbol (`edit`).
    Edit,
}

/// Un paso del rebase interactivo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RebaseStep {
    pub action: RebaseAction,
    pub commit: Oid,
    /// Mensaje nuevo para `Reword`.
    pub message: Option<String>,
}

/// Lista de tareas de `git rebase -i` para `steps`. Los mensajes de
/// `Reword` se escriben en archivos de `dir` y se aplican con `exec`, sin
/// abrir un editor.
pub fn rebase_todo(steps: &[RebaseStep], dir: &Path) -> std::io::Result<String> {
    let mut todo = String::new();
    for (ix, step) in steps.iter().enumerate() {
        let verb = match step.action {
            RebaseAction::Pick | RebaseAction::Reword => "pick",
            RebaseAction::Squash => "squash",
            RebaseAction::Fixup => "fixup",
            RebaseAction::Drop => "drop",
            RebaseAction::Edit => "edit",
        };
        let _ = writeln!(todo, "{verb} {}", step.commit);
        if let (RebaseAction::Reword, Some(message)) = (step.action, &step.message) {
            let file = dir.join(format!("freekraken-reword-{ix}"));
            std::fs::write(&file, message)?;
            let _ = writeln!(
                todo,
                "exec git commit --amend --only --no-verify --allow-empty -q -F {}",
                sh_quote(&file)
            );
        }
    }
    Ok(todo)
}

/// Cómo fusionar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MergeMode {
    /// Avance rápido si se puede; si no, commit de merge.
    #[default]
    Default,
    /// Siempre commit de merge.
    NoFastForward,
    /// Solo avance rápido.
    FastForwardOnly,
    /// Junta los cambios en el índice sin commit (squash).
    Squash,
}

/// Lado de un conflicto.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictSide {
    /// La rama actual («nuestra»).
    Ours,
    /// La que llega («suya»).
    Theirs,
}

/// Versiones de un archivo en conflicto (etapas 1, 2 y 3 del índice).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConflictVersions {
    pub base: Option<String>,
    pub ours: Option<String>,
    pub theirs: Option<String>,
}

/// Opciones de `git clone`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloneOptions {
    pub url: String,
    pub dest: PathBuf,
    pub branch: Option<String>,
    /// Historial limitado a los últimos `depth` commits.
    pub depth: Option<u32>,
    /// Sin blobs hasta que hagan falta (`--filter=blob:none`).
    pub blobless: bool,
    pub recurse_submodules: bool,
    /// Historial desde esta fecha (`--shallow-since`, formato de git).
    pub shallow_since: Option<String>,
    /// Sparse checkout en modo cono con estos directorios (vacío: solo los
    /// archivos de la raíz).
    pub sparse: Option<Vec<String>>,
    /// Opciones de `git clone` escritas a mano, ya separadas.
    pub extra_args: Vec<String>,
}

/// Estado de la firma de un commit (`%G?`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureStatus {
    /// `G` válida, `U` válida sin confianza, `B` mala, `X`/`Y` caducada,
    /// `R` revocada, `E` no verificable, `N` sin firma.
    pub code: char,
    pub signer: String,
}

impl SignatureStatus {
    pub fn unsigned() -> Self {
        Self {
            code: 'N',
            signer: String::new(),
        }
    }

    /// Clave del texto que explica el estado.
    pub fn text_key(&self) -> &'static str {
        match self.code {
            'G' => "right.signature_good",
            'U' => "right.signature_untrusted",
            'X' | 'Y' => "right.signature_expired",
            'E' => "right.signature_unknown",
            _ => "right.signature_bad",
        }
    }

    pub fn is_signed(&self) -> bool {
        self.code != 'N'
    }

    pub fn is_good(&self) -> bool {
        matches!(self.code, 'G' | 'U')
    }
}

/// Ruta con barras normales, como la espera git en el índice.
fn git_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Rutas de las líneas `ruta:N: leftover conflict marker` de
/// `git diff --check`, sin repetir. El resto de avisos (espacios) se ignora.
pub(crate) fn leftover_markers(text: &str) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = Vec::new();
    for line in text.lines() {
        let Some(rest) = line.strip_suffix(": leftover conflict marker") else {
            continue;
        };
        let Some((path, number)) = rest.rsplit_once(':') else {
            continue;
        };
        if number.chars().all(|c| c.is_ascii_digit()) {
            let path = PathBuf::from(path);
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
    }
    paths
}

/// Comillas simples para `sh` (`GIT_SEQUENCE_EDITOR` lo ejecuta un shell).
fn sh_quote(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    format!("'{}'", text.replace('\'', r"'\''"))
}

impl GitCli {
    /// Directorio `.git` del repo.
    pub fn git_dir(&self) -> Result<PathBuf> {
        let out = self.run(&["rev-parse", "--absolute-git-dir"], None)?;
        Ok(self.output_path(out.stdout.trim()))
    }

    // ── Merge, rebase, cherry-pick, revert ─────────────────────────────────

    pub fn merge(&self, target: &str, mode: MergeMode, message: Option<&str>) -> Result<CmdOutput> {
        let mut args = vec!["merge", "--no-edit"];
        match mode {
            MergeMode::Default => {}
            MergeMode::NoFastForward => args.push("--no-ff"),
            MergeMode::FastForwardOnly => args.push("--ff-only"),
            MergeMode::Squash => args.push("--squash"),
        }
        if let Some(message) = message {
            args.extend(["-m", message]);
        }
        args.extend(["--end-of-options", target]);
        self.run(&args, None)
    }

    /// Rebase de `branch` (la actual si es `None`) sobre `onto`. Con
    /// rama, git cambia a ella primero.
    pub fn rebase(&self, onto: &str, branch: Option<&str>) -> Result<CmdOutput> {
        let mut args = vec!["rebase", "--end-of-options", onto];
        if let Some(branch) = branch {
            self.check_branch_name(branch)?;
            args.push(branch);
        }
        self.run(&args, None)
    }

    /// Pone sobre `onto` los commits de la rama actual que siguen a `base`.
    pub fn rebase_from(&self, onto: &str, base: Oid) -> Result<CmdOutput> {
        let base = base.to_string();
        self.run(&["rebase", "--onto", onto, "--end-of-options", &base], None)
    }

    /// Rebase interactivo desde `base` siguiendo `steps` (del más antiguo al
    /// más nuevo). Los cambios sin commitear se guardan en un stash y se
    /// restauran al terminar (`--autostash`).
    pub fn rebase_interactive(&self, base: &str, steps: &[RebaseStep]) -> Result<CmdOutput> {
        let dir = self.git_dir()?;
        let todo = rebase_todo(steps, &dir)?;
        let file = dir.join("freekraken-rebase-todo");
        std::fs::write(&file, todo)?;
        let editor = format!("cp {}", sh_quote(&file));
        let result = self.clone().with_env("GIT_SEQUENCE_EDITOR", editor).run(
            &["rebase", "-i", "--autostash", "--end-of-options", base],
            None,
        );
        let _ = std::fs::remove_file(&file);
        result
    }

    /// Aplica `commits` sobre la rama actual. Si alguno es un merge, se toma
    /// su primer padre como base (`-m 1`, que git acepta también en los
    /// commits normales).
    pub fn cherry_pick(&self, commits: &[Oid]) -> Result<CmdOutput> {
        let mut args: Vec<String> = vec!["cherry-pick".into()];
        if commits
            .iter()
            .any(|c| self.resolve(&format!("{c}^2")).is_some())
        {
            args.extend(["-m".into(), "1".into()]);
        }
        args.extend(commits.iter().map(ToString::to_string));
        self.run(&args, None)
    }

    /// Revierte `commit`. En un merge, `mainline` dice qué padre se toma
    /// como base (1 por defecto).
    pub fn revert(&self, commit: Oid, mainline: Option<u32>) -> Result<CmdOutput> {
        let mut args: Vec<String> = vec!["revert".into(), "--no-edit".into()];
        if let Some(parent) = mainline {
            args.push("-m".into());
            args.push(parent.to_string());
        }
        args.push(commit.to_string());
        self.run(&args, None)
    }

    pub fn sequence_continue(&self, sequence: Sequence) -> Result<CmdOutput> {
        self.run(&[sequence.command(), "--continue"], None)
    }

    /// Continúa un rebase detenido en un `edit`: añade todos los cambios
    /// del árbol de trabajo (también los archivos nuevos) y sigue; git los
    /// junta con el commit en el que se detuvo.
    pub fn continue_edit(&self) -> Result<CmdOutput> {
        self.run(&["add", "-A"], None)?;
        self.run(&["rebase", "--continue"], None)
    }

    /// Mensaje que git propone para el merge a medias o el squash recién
    /// hecho (`MERGE_MSG` o `SQUASH_MSG`), sin las líneas de comentario.
    pub fn pending_merge_message(&self) -> Option<String> {
        let dir = self.git_dir().ok()?;
        let text = ["MERGE_MSG", "SQUASH_MSG"]
            .iter()
            .find_map(|f| std::fs::read_to_string(dir.join(f)).ok())?;
        let message = text
            .lines()
            .filter(|l| !l.starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n");
        let message = message.trim();
        (!message.is_empty()).then(|| message.to_owned())
    }

    /// Termina el merge a medias con `message` en lugar del propuesto.
    pub fn continue_merge_with(&self, message: &str) -> Result<CmdOutput> {
        let dir = self.git_dir()?;
        std::fs::write(dir.join("MERGE_MSG"), format!("{}\n", message.trim_end()))?;
        self.sequence_continue(Sequence::Merge)
    }

    pub fn sequence_abort(&self, sequence: Sequence) -> Result<CmdOutput> {
        self.run(&[sequence.command(), "--abort"], None)
    }

    /// Salta el commit actual (no existe en merge).
    pub fn sequence_skip(&self, sequence: Sequence) -> Result<CmdOutput> {
        if sequence == Sequence::Merge {
            return Err(GitError::Backend("merge no admite --skip".into()));
        }
        self.run(&[sequence.command(), "--skip"], None)
    }

    // ── Conflictos ─────────────────────────────────────────────────────────

    /// Archivos con marcas de conflicto olvidadas (`git diff --check`): en
    /// lo preparado (`cached`) o en el árbol de trabajo.
    pub fn conflict_markers(&self, cached: bool) -> Result<Vec<PathBuf>> {
        let mut args = vec![
            "-c",
            "core.quotePath=false",
            "diff",
            "--check",
            "--no-color",
        ];
        if cached {
            args.push("--cached");
        }
        let (_, out) = self.run_code(&args)?;
        Ok(leftover_markers(&out.stdout))
    }

    /// Hay archivos en conflicto en el índice.
    pub fn has_conflicts(&self) -> Result<bool> {
        let out = self.run(&["ls-files", "--unmerged", "-z"], None)?;
        Ok(!out.stdout.is_empty())
    }

    /// Archivos que darían conflicto al fusionar `theirs` en `ours`, sin
    /// tocar el árbol de trabajo (`git merge-tree`).
    pub fn predict_conflicts(&self, ours: &str, theirs: &str) -> Result<Vec<PathBuf>> {
        let (code, out) = self.run_code(&[
            "merge-tree",
            "--write-tree",
            "--name-only",
            "--no-messages",
            "--end-of-options",
            ours,
            theirs,
        ])?;
        match code {
            Some(0) => Ok(Vec::new()),
            Some(1) => Ok(out
                .stdout
                .lines()
                .skip(1)
                .filter(|l| !l.is_empty())
                .map(PathBuf::from)
                .collect()),
            _ => Err(GitError::Command {
                command: "merge-tree".into(),
                code,
                stderr: out.stderr.trim().to_owned(),
            }),
        }
    }

    /// Resuelve conflictos tomando entero un lado y los marca resueltos. Si
    /// ese lado borró el archivo, el archivo se borra. En un submódulo, el
    /// índice pasa a apuntar al commit de ese lado.
    pub fn resolve_with(&self, paths: &[PathBuf], side: ConflictSide) -> Result<CmdOutput> {
        let (flag, stage) = match side {
            ConflictSide::Ours => ("--ours", 2),
            ConflictSide::Theirs => ("--theirs", 3),
        };
        let mut keep = Vec::new();
        let mut gone = Vec::new();
        for path in paths {
            let entry = self
                .conflict_stages(path)?
                .into_iter()
                .find(|(n, _)| *n == stage);
            match entry {
                Some((_, entry)) if entry.is_submodule() => {
                    let info = format!("160000,{},{}", entry.oid, git_path(path));
                    self.run(&["update-index", "--cacheinfo", &info], None)?;
                }
                Some(_) => keep.push(path.clone()),
                None => gone.push(path),
            }
        }
        if !keep.is_empty() {
            let mut args: Vec<std::ffi::OsString> =
                vec!["checkout".into(), flag.into(), "--".into()];
            args.extend(keep.iter().map(|p| p.as_os_str().to_owned()));
            self.run(&args, None)?;
            self.mark_resolved(&keep)?;
        }
        if !gone.is_empty() {
            let mut args: Vec<std::ffi::OsString> = vec![
                "rm".into(),
                "-q".into(),
                "--ignore-unmatch".into(),
                "--".into(),
            ];
            args.extend(gone.iter().map(|p| p.as_os_str().to_owned()));
            self.run(&args, None)?;
        }
        Ok(CmdOutput::default())
    }

    /// Las etapas del índice de un archivo en conflicto (1 base, 2 nuestra,
    /// 3 suya), sin tamaños ni asuntos.
    fn conflict_stages(&self, path: &Path) -> Result<Vec<(u8, ConflictStage)>> {
        let mut args: Vec<std::ffi::OsString> = vec![
            "ls-files".into(),
            "--unmerged".into(),
            "-z".into(),
            "--".into(),
        ];
        args.push(path.as_os_str().to_owned());
        let out = self.run(&args, None)?;
        Ok(out
            .stdout
            .split('\0')
            .filter_map(|record| {
                let (meta, _) = record.split_once('\t')?;
                let mut parts = meta.split(' ');
                let mode = u32::from_str_radix(parts.next()?, 8).ok()?;
                let oid = parts.next()?.parse().ok()?;
                let stage = parts.next()?.parse().ok()?;
                Some((
                    stage,
                    ConflictStage {
                        mode,
                        oid,
                        size: None,
                        summary: None,
                    },
                ))
            })
            .collect())
    }

    /// Qué tipo de conflicto tiene `path` y sus etapas: tamaño de cada
    /// versión y, en un submódulo presente, el asunto de cada commit.
    pub fn conflict_info(&self, path: &Path) -> Result<ConflictInfo> {
        let mut stages = [None, None, None];
        for (stage, mut entry) in self.conflict_stages(path)? {
            if entry.is_submodule() {
                let sub = self.at(self.workdir().join(path));
                entry.summary = sub
                    .run(&["log", "-1", "--format=%s", &entry.oid.to_string()], None)
                    .ok()
                    .filter(|_| sub.workdir().join(".git").exists())
                    .map(|out| out.stdout.trim().to_owned())
                    .filter(|s| !s.is_empty());
            } else {
                entry.size = self
                    .run(&["cat-file", "-s", &entry.oid.to_string()], None)
                    .ok()
                    .and_then(|out| out.stdout.trim().parse().ok());
            }
            if let Some(slot) = stages.get_mut(usize::from(stage).wrapping_sub(1)) {
                *slot = Some(entry);
            }
        }
        let [base, ours, theirs] = stages;
        let kind = match (&ours, &theirs) {
            _ if [&base, &ours, &theirs]
                .iter()
                .any(|s| s.as_ref().is_some_and(ConflictStage::is_submodule)) =>
            {
                ConflictKind::Submodule
            }
            (Some(ours), Some(theirs)) if self.is_binary_pair(ours.oid, theirs.oid) => {
                ConflictKind::Binary
            }
            (Some(_), Some(_)) => ConflictKind::Text,
            _ => ConflictKind::Deleted,
        };
        Ok(ConflictInfo {
            kind,
            base,
            ours,
            theirs,
        })
    }

    /// git ve como binario alguno de los dos blobs (`diff --numstat` da `-`).
    fn is_binary_pair(&self, ours: Oid, theirs: Oid) -> bool {
        if ours == theirs {
            return false;
        }
        self.run(
            &["diff", "--numstat", &ours.to_string(), &theirs.to_string()],
            None,
        )
        .is_ok_and(|out| out.stdout.starts_with("-\t-"))
    }

    /// Escribe el contenido de un blob en `dest` (para abrir una versión de
    /// un archivo en conflicto con el programa del sistema).
    pub fn write_blob(&self, oid: Oid, dest: &Path) -> Result<()> {
        let bytes = self.run_bytes(&["cat-file", "blob", &oid.to_string()])?;
        std::fs::write(dest, bytes)?;
        Ok(())
    }

    /// El archivo en conflicto con las tres partes (estilo diff3), generado
    /// desde las etapas del índice. Si el archivo ya no tiene marcas (se
    /// editó a mano) o falta una etapa, se devuelve tal cual está en disco.
    pub fn conflict_text(&self, path: &Path, labels: [&str; 3]) -> Result<String> {
        let on_disk = std::fs::read_to_string(self.workdir().join(path)).unwrap_or_default();
        if !on_disk.contains("<<<<<<<") {
            return Ok(on_disk);
        }
        let versions = self.conflict_versions(path);
        let (Some(ours), Some(theirs)) = (&versions.ours, &versions.theirs) else {
            return Ok(on_disk);
        };
        let dir = self.git_dir()?;
        let files = [
            (dir.join("freekraken-merge-ours"), ours.as_str()),
            (
                dir.join("freekraken-merge-base"),
                versions.base.as_deref().unwrap_or(""),
            ),
            (dir.join("freekraken-merge-theirs"), theirs.as_str()),
        ];
        for (file, text) in &files {
            std::fs::write(file, text)?;
        }
        let [ours_label, base_label, theirs_label] = labels;
        let result = self.run_code(&[
            std::ffi::OsStr::new("merge-file"),
            "-p".as_ref(),
            "--diff3".as_ref(),
            "-L".as_ref(),
            ours_label.as_ref(),
            "-L".as_ref(),
            base_label.as_ref(),
            "-L".as_ref(),
            theirs_label.as_ref(),
            files[0].0.as_os_str(),
            files[1].0.as_os_str(),
            files[2].0.as_os_str(),
        ]);
        for (file, _) in &files {
            let _ = std::fs::remove_file(file);
        }
        match result? {
            // El código es el número de conflictos (negativo si falla).
            (Some(code), out) if (0..128).contains(&code) => Ok(out.stdout),
            _ => Ok(on_disk),
        }
    }

    /// Abre la herramienta de merge configurada (`merge.tool`) para `path`,
    /// sin esperar a que termine.
    pub fn launch_mergetool(&self, path: &Path, tool: Option<&str>) -> Result<()> {
        let mut args: Vec<std::ffi::OsString> = vec!["mergetool".into(), "--no-prompt".into()];
        if let Some(tool) = tool {
            args.push(format!("--tool={tool}").into());
        }
        args.push("--".into());
        args.push(path.as_os_str().to_owned());
        self.launch(&args)
    }

    /// Abre la herramienta de diff configurada (`diff.tool`) para `path`
    /// entre `base` (o el padre) y `commit`; sin commit, el WIP.
    pub fn launch_difftool(
        &self,
        path: &Path,
        commit: Option<Oid>,
        base: Option<Oid>,
        tool: Option<&str>,
    ) -> Result<()> {
        let mut args: Vec<std::ffi::OsString> = vec!["difftool".into(), "--no-prompt".into()];
        if let Some(tool) = tool {
            args.push(format!("--tool={tool}").into());
        }
        match (base, commit) {
            (Some(base), Some(commit)) => {
                args.push(base.to_string().into());
                args.push(commit.to_string().into());
            }
            (None, Some(commit)) => {
                args.push(format!("{commit}^!").into());
            }
            // `base` frente al árbol de trabajo.
            (Some(base), None) => args.push(base.to_string().into()),
            (None, None) => {}
        }
        args.push("--".into());
        args.push(path.as_os_str().to_owned());
        self.launch(&args)
    }

    /// Abre la herramienta de diff con todo el repo: `HEAD` frente al árbol
    /// de trabajo, carpeta contra carpeta.
    pub fn launch_dir_difftool(&self, tool: Option<&str>) -> Result<()> {
        let mut args = vec![
            "difftool".to_owned(),
            "--no-prompt".into(),
            "--dir-diff".into(),
        ];
        if let Some(tool) = tool {
            args.push(format!("--tool={tool}"));
        }
        args.push("HEAD".into());
        self.launch(&args)
    }

    /// Marca resueltos los archivos (con su contenido actual).
    pub fn mark_resolved(&self, paths: &[PathBuf]) -> Result<CmdOutput> {
        self.stage(paths)
    }

    /// Escribe el resultado de un conflicto y lo marca resuelto.
    pub fn write_resolution(&self, path: &Path, content: &str) -> Result<CmdOutput> {
        std::fs::write(self.workdir().join(path), content)?;
        self.mark_resolved(&[path.to_path_buf()])
    }

    /// Las tres versiones de un archivo en conflicto.
    pub fn conflict_versions(&self, path: &Path) -> ConflictVersions {
        let stage = |n: u8| {
            let spec = format!(":{n}:{}", path.to_string_lossy().replace('\\', "/"));
            self.run(&["show", &spec], None).ok().map(|o| o.stdout)
        };
        ConflictVersions {
            base: stage(1),
            ours: stage(2),
            theirs: stage(3),
        }
    }

    // ── Archivos, parches ──────────────────────────────────────────────────

    /// Devuelve `paths` a como estaban en `commit` (árbol e índice). Los que
    /// el commit no tiene se quitan.
    pub fn restore_files(&self, commit: Oid, paths: &[PathBuf]) -> Result<CmdOutput> {
        let mut args: Vec<std::ffi::OsString> = vec![
            "restore".into(),
            "--staged".into(),
            "--worktree".into(),
            format!("--source={commit}").into(),
            "--".into(),
        ];
        args.extend(paths.iter().map(|p| p.as_os_str().to_owned()));
        self.run(&args, None)
    }

    /// Parche de `commit` en formato `format-patch`.
    pub fn create_patch(&self, commit: Oid) -> Result<String> {
        let out = self.run(
            &["format-patch", "-1", "--stdout", &commit.to_string()],
            None,
        )?;
        Ok(out.stdout)
    }

    /// Aplica un archivo de parche: con `am`, como commits; si no, solo
    /// los cambios en el árbol de trabajo.
    pub fn apply_patch_file(&self, file: &Path, am: bool) -> Result<CmdOutput> {
        let mut args: Vec<std::ffi::OsString> = if am {
            vec!["am".into(), "--3way".into()]
        } else {
            vec!["apply".into(), "--3way".into()]
        };
        args.push(file.as_os_str().to_owned());
        self.run(&args, None)
    }

    // ── Worktrees y submódulos ─────────────────────────────────────────────

    /// Crea un worktree en `path`. Con `new_branch`, crea la rama `branch`
    /// desde HEAD.
    pub fn worktree_add(&self, path: &Path, branch: &str, new_branch: bool) -> Result<CmdOutput> {
        let mut args: Vec<std::ffi::OsString> = vec!["worktree".into(), "add".into()];
        if new_branch {
            self.check_branch_name(branch)?;
            args.push("-b".into());
            args.push(branch.into());
            args.push(path.as_os_str().to_owned());
        } else {
            args.push(path.as_os_str().to_owned());
            args.push(branch.into());
        }
        self.run(&args, None)
    }

    /// Worktree en `start` (un commit): con la rama nueva `branch` o, sin
    /// ella, con HEAD desacoplado.
    pub fn worktree_add_at(
        &self,
        path: &Path,
        branch: Option<&str>,
        start: &str,
    ) -> Result<CmdOutput> {
        let mut args: Vec<std::ffi::OsString> = vec!["worktree".into(), "add".into()];
        match branch {
            Some(branch) => {
                self.check_branch_name(branch)?;
                args.push("-b".into());
                args.push(branch.into());
            }
            None => args.push("--detach".into()),
        }
        args.push(path.as_os_str().to_owned());
        args.push(start.into());
        self.run(&args, None)
    }

    pub fn worktree_remove(&self, path: &Path, force: bool) -> Result<CmdOutput> {
        let mut args: Vec<std::ffi::OsString> = vec!["worktree".into(), "remove".into()];
        if force {
            args.push("--force".into());
        }
        args.push(path.as_os_str().to_owned());
        self.run(&args, None)
    }

    /// Comprueba que los commits de `branch` están en alguna otra rama que
    /// no sea su copia en `remote`, para poder borrar las dos sin perderlos.
    pub fn check_branch_kept_elsewhere(
        &self,
        branch: &str,
        remote: &str,
        name: &str,
    ) -> Result<()> {
        let out = self.run(
            &[
                "for-each-ref",
                "--format=%(refname) %(symref)",
                &format!("--contains=refs/heads/{branch}"),
                "refs/heads",
                "refs/remotes",
            ],
            None,
        )?;
        let own = [
            format!("refs/heads/{branch}"),
            format!("refs/remotes/{remote}/{name}"),
        ];
        let kept = out.stdout.lines().any(|line| {
            let (refname, symref) = line.split_once(' ').unwrap_or((line, ""));
            symref.is_empty() && !own.iter().any(|own| own == refname)
        });
        // La copia remota puede llevar commits que la local no tiene.
        let ahead = self
            .run(
                &[
                    "rev-list",
                    "--count",
                    &format!("refs/heads/{branch}..{}", own[1]),
                    "--",
                ],
                None,
            )?
            .stdout;
        if kept && ahead.trim() == "0" {
            Ok(())
        } else {
            Err(GitError::Backend(format!(
                "la rama {branch} tiene commits que no están en ninguna otra rama"
            )))
        }
    }

    /// Rehace los enlaces entre el repo y sus worktrees después de mover
    /// alguno de ellos (`git worktree repair`). Desde el repo principal
    /// arregla los enlaces hacia los worktrees de `paths` (sus nuevas
    /// carpetas); desde un worktree, el enlace hacia el repo principal.
    pub fn worktree_repair(&self, paths: &[&Path]) -> Result<CmdOutput> {
        let mut args: Vec<std::ffi::OsString> = vec!["worktree".into(), "repair".into()];
        if !paths.is_empty() {
            args.push("--".into());
            args.extend(paths.iter().map(|p| p.as_os_str().to_owned()));
        }
        self.run(&args, None)
    }

    pub fn submodule_update(
        &self,
        init: bool,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(Progress),
    ) -> Result<CmdOutput> {
        let mut args = vec!["submodule", "update", "--recursive", "--progress"];
        if init {
            args.push("--init");
        }
        self.run_with_progress(&args, cancel, on_progress)
    }

    /// Descarga el contenido LFS de la rama actual (`git lfs pull`).
    pub fn lfs_pull(
        &self,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(Progress),
    ) -> Result<CmdOutput> {
        self.run_with_progress(&["lfs", "pull"], cancel, on_progress)
    }

    /// Mantenimiento del repo (`git maintenance run`): gc, commit-graph y
    /// lo que tenga configurado.
    pub fn maintenance(
        &self,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(Progress),
    ) -> Result<CmdOutput> {
        self.run_with_progress(&["maintenance", "run"], cancel, on_progress)
    }

    /// Escribe el archivo commit-graph con todo lo alcanzable desde las refs
    /// (`git commit-graph write --reachable`). Con él, el orden topológico
    /// del grafo no tiene que leer todo el historial antes de la primera fila.
    pub fn write_commit_graph(
        &self,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(Progress),
    ) -> Result<CmdOutput> {
        self.run_with_progress(
            &["commit-graph", "write", "--reachable", "--progress"],
            cancel,
            on_progress,
        )
    }

    /// El mantenimiento programado lo lanza el sistema (cron, systemd,
    /// launchd o el programador de tareas) con la configuración global del
    /// usuario, no con la de un perfil: se registra siempre ahí.
    fn for_scheduler(&self) -> Self {
        self.clone().without_env("GIT_CONFIG_GLOBAL")
    }

    /// Programa el mantenimiento en segundo plano de este repo (`git
    /// maintenance start`: lo registra y activa el programador del sistema)
    /// o lo quita (`git maintenance unregister`, que no toca los demás).
    pub fn schedule_maintenance(&self, enable: bool) -> Result<CmdOutput> {
        let action = if enable { "start" } else { "unregister" };
        self.for_scheduler().run(&["maintenance", action], None)
    }

    /// Si el repo está registrado para el mantenimiento programado
    /// (`maintenance.repo` en la configuración global).
    pub fn maintenance_scheduled(&self) -> bool {
        let Ok(out) = self.for_scheduler().run(
            &["config", "--global", "--get-all", "maintenance.repo"],
            None,
        ) else {
            return false;
        };
        let Ok(top) = self.run(&["rev-parse", "--show-toplevel"], None) else {
            return false;
        };
        let canonical = |p: &str| std::fs::canonicalize(self.output_path(p.trim())).ok();
        let here = canonical(&top.stdout);
        here.is_some() && out.stdout.lines().any(|line| canonical(line) == here)
    }

    /// `git gc`: compacta los objetos y borra los inalcanzables caducados.
    pub fn gc(
        &self,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(Progress),
    ) -> Result<CmdOutput> {
        self.run_with_progress(&["gc"], cancel, on_progress)
    }

    // ── Remotos ────────────────────────────────────────────────────────────

    /// Añade el remoto `name` con `url`.
    pub fn remote_add(&self, name: &str, url: &str) -> Result<CmdOutput> {
        if name.starts_with('-') || url.starts_with('-') {
            return Err(GitError::Backend(format!(
                "nombre de remoto no válido: {name}"
            )));
        }
        self.run(&["remote", "add", "--", name, url], None)
    }

    /// Pasa a usar un fork: el remoto `origin` se renombra a `upstream` (el
    /// repo original) y el fork entra como `origin`. Las ramas que seguían a
    /// `origin` siguen al original.
    pub fn use_fork(&self, fork_url: &str) -> Result<CmdOutput> {
        if fork_url.starts_with('-') {
            return Err(GitError::Backend(format!(
                "URL de remoto no válida: {fork_url}"
            )));
        }
        self.run(&["remote", "rename", "origin", "upstream"], None)?;
        self.run(&["remote", "add", "--", "origin", fork_url], None)
    }

    /// Trae `refspec` de `remote` (por ejemplo, la rama de un pull request).
    pub fn fetch_refspec(
        &self,
        remote: &str,
        refspec: &str,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(Progress),
    ) -> Result<CmdOutput> {
        self.run_with_progress(
            &["fetch", "--progress", "--end-of-options", remote, refspec],
            cancel,
            on_progress,
        )
    }

    // ── Firma ──────────────────────────────────────────────────────────────

    /// Firmas de varios commits de una vez.
    pub fn signatures(&self, commits: &[Oid]) -> Result<Vec<(Oid, SignatureStatus)>> {
        let mut args = vec![
            "log".to_owned(),
            "--no-walk=unsorted".to_owned(),
            "--format=%H%x00%G?%x00%GS".to_owned(),
        ];
        args.extend(commits.iter().map(ToString::to_string));
        let out = self.run(&args, None)?;
        Ok(out
            .stdout
            .lines()
            .filter_map(|line| {
                let mut parts = line.splitn(3, '\0');
                Some((
                    parts.next()?.parse().ok()?,
                    SignatureStatus {
                        code: parts.next()?.chars().next().unwrap_or('N'),
                        signer: parts.next().unwrap_or_default().to_owned(),
                    },
                ))
            })
            .collect())
    }

    /// Estado de la firma de `commit` según `git log --format=%G?`.
    pub fn signature(&self, commit: Oid) -> Result<SignatureStatus> {
        let out = self.run(
            &["log", "-1", "--format=%G?%x00%GS", &commit.to_string()],
            None,
        )?;
        let text = out.stdout.trim_end();
        let (code, signer) = text.split_once('\0').unwrap_or((text, ""));
        Ok(SignatureStatus {
            code: code.chars().next().unwrap_or('N'),
            signer: signer.to_owned(),
        })
    }
}

/// Clona un repositorio en `options.dest` (no necesita un repo previo).
pub fn clone(
    options: &CloneOptions,
    base: &GitCli,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(Progress),
) -> Result<CmdOutput> {
    let parent = options
        .dest
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    std::fs::create_dir_all(&parent)?;
    let git = base.at(parent);
    let mut args: Vec<std::ffi::OsString> = vec!["clone".into(), "--progress".into()];
    if let Some(branch) = &options.branch {
        args.push("--branch".into());
        args.push(branch.into());
    }
    if let Some(depth) = options.depth {
        args.push("--depth".into());
        args.push(depth.to_string().into());
    }
    if options.blobless {
        args.push("--filter=blob:none".into());
    }
    if options.recurse_submodules {
        args.push("--recurse-submodules".into());
    }
    if let Some(since) = options.shallow_since.as_deref().map(str::trim)
        && !since.is_empty()
    {
        args.push(format!("--shallow-since={since}").into());
    }
    if options.sparse.is_some() {
        args.push("--sparse".into());
    }
    args.extend(options.extra_args.iter().map(Into::into));
    args.push("--end-of-options".into());
    args.push(options.url.clone().into());
    args.push(options.dest.as_os_str().to_owned());
    let mut out = git.run_with_progress(&args, cancel, on_progress)?;
    if let Some(dirs) = options.sparse.as_ref().filter(|d| !d.is_empty()) {
        let set = base.at(options.dest.clone()).sparse_checkout_set(dirs)?;
        out.stderr.push_str(&set.stderr);
    }
    Ok(out)
}

/// Crea un repositorio vacío en `path`.
pub fn init(path: &Path, initial_branch: Option<&str>, base: &GitCli) -> Result<CmdOutput> {
    std::fs::create_dir_all(path)?;
    let git = base.at(path.to_path_buf());
    let mut args = vec!["init", "-q"];
    if let Some(branch) = initial_branch {
        args.extend(["-b", branch]);
    }
    git.run(&args, None)
}
