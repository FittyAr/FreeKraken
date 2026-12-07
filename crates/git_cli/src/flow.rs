//! Sparse checkout en modo cone y gitflow hecho con comandos `git`
//! normales (sin la extensión git-flow): la configuración se guarda en las
//! mismas claves `gitflow.*` para que ambas se entiendan.

use std::fmt::Write as _;

use freekraken_git::{GitError, Result};

use crate::runner::{CmdOutput, GitCli};

/// Nombres y prefijos de gitflow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitflowConfig {
    /// Rama de producción.
    pub main: String,
    /// Rama de integración.
    pub develop: String,
    pub feature: String,
    pub release: String,
    pub hotfix: String,
    /// Prefijo de los tags de versión (`v`, o vacío).
    pub version_tag: String,
}

impl Default for GitflowConfig {
    fn default() -> Self {
        Self {
            main: "main".into(),
            develop: "develop".into(),
            feature: "feature/".into(),
            release: "release/".into(),
            hotfix: "hotfix/".into(),
            version_tag: String::new(),
        }
    }
}

/// Tipo de rama de gitflow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FlowKind {
    Feature,
    Release,
    Hotfix,
}

impl FlowKind {
    pub const ALL: [FlowKind; 3] = [FlowKind::Feature, FlowKind::Release, FlowKind::Hotfix];

    /// Prefijo de las ramas de este tipo.
    pub fn prefix(self, config: &GitflowConfig) -> &str {
        match self {
            FlowKind::Feature => &config.feature,
            FlowKind::Release => &config.release,
            FlowKind::Hotfix => &config.hotfix,
        }
    }

    /// Rama desde la que se empieza.
    pub fn base(self, config: &GitflowConfig) -> &str {
        match self {
            FlowKind::Feature | FlowKind::Release => &config.develop,
            FlowKind::Hotfix => &config.main,
        }
    }

    /// Una release o un hotfix terminan en producción con un tag.
    pub fn is_versioned(self) -> bool {
        !matches!(self, FlowKind::Feature)
    }
}

/// Opciones al terminar una rama de gitflow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinishOptions {
    /// Borrar la rama al terminar.
    pub delete_branch: bool,
    /// Feature: rebase sobre la rama de integración antes de fusionar.
    pub rebase: bool,
    /// Release y hotfix: mensaje del tag (por defecto, el nombre).
    pub tag_message: Option<String>,
}

impl Default for FinishOptions {
    fn default() -> Self {
        Self {
            delete_branch: true,
            rebase: false,
            tag_message: None,
        }
    }
}

/// Archivo en `.git` con el final de gitflow detenido por conflictos.
const PENDING_FILE: &str = "freekraken-gitflow-finish";

/// Un final de gitflow que se detuvo por conflictos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingFinish {
    pub kind: FlowKind,
    /// Nombre sin el prefijo.
    pub name: String,
    pub options: FinishOptions,
}

impl PendingFinish {
    /// Una línea por campo; el mensaje del tag, al final, puede tener varias.
    fn encode(&self) -> String {
        let kind = match self.kind {
            FlowKind::Feature => "feature",
            FlowKind::Release => "release",
            FlowKind::Hotfix => "hotfix",
        };
        let flag = |b: bool| if b { "1" } else { "0" };
        let mut text = format!(
            "{kind}\n{}\n{}\n{}\n",
            self.name,
            flag(self.options.delete_branch),
            flag(self.options.rebase)
        );
        if let Some(message) = &self.options.tag_message {
            text.push_str(message);
        }
        text
    }

    fn decode(text: &str) -> Option<Self> {
        let mut parts = text.splitn(5, '\n');
        let kind = match parts.next()? {
            "feature" => FlowKind::Feature,
            "release" => FlowKind::Release,
            "hotfix" => FlowKind::Hotfix,
            _ => return None,
        };
        let name = parts.next()?.to_owned();
        let delete_branch = parts.next()? == "1";
        let rebase = parts.next()? == "1";
        let tag_message = parts.next().filter(|m| !m.is_empty()).map(str::to_owned);
        (!name.is_empty()).then_some(Self {
            kind,
            name,
            options: FinishOptions {
                delete_branch,
                rebase,
                tag_message,
            },
        })
    }
}

const CONFIG_KEYS: [&str; 6] = [
    "gitflow.branch.master",
    "gitflow.branch.develop",
    "gitflow.prefix.feature",
    "gitflow.prefix.release",
    "gitflow.prefix.hotfix",
    "gitflow.prefix.versiontag",
];

impl GitCli {
    // ── Sparse checkout ────────────────────────────────────────────────────

    /// Directorios del sparse checkout, o `None` si no está activado.
    pub fn sparse_checkout(&self) -> Result<Option<Vec<String>>> {
        let (_, out) = self.run_code(&["config", "--bool", "core.sparseCheckout"])?;
        if out.stdout.trim() != "true" {
            return Ok(None);
        }
        let list = self.run(&["sparse-checkout", "list"], None)?;
        Ok(Some(
            list.stdout
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_owned)
                .collect(),
        ))
    }

    /// Activa el sparse checkout en modo cone con estos directorios (sin
    /// ninguno, solo quedan los archivos de la raíz).
    pub fn sparse_checkout_set(&self, dirs: &[String]) -> Result<CmdOutput> {
        let mut input = String::new();
        for dir in dirs {
            let dir = dir.trim().trim_matches('/');
            if !dir.is_empty() {
                let _ = writeln!(input, "{dir}");
            }
        }
        self.run(
            &["sparse-checkout", "set", "--cone", "--stdin"],
            Some(input.as_bytes()),
        )
    }

    /// Vuelve a aplicar las reglas del sparse checkout: quita del árbol de
    /// trabajo lo que quedó fuera (tras un merge con conflictos, un
    /// checkout de otra herramienta…) y trae lo que falta.
    pub fn sparse_checkout_reapply(&self) -> Result<CmdOutput> {
        self.run(&["sparse-checkout", "reapply"], None)
    }

    /// Vuelve a tener todos los archivos en el árbol de trabajo.
    pub fn sparse_checkout_disable(&self) -> Result<CmdOutput> {
        self.run(&["sparse-checkout", "disable"], None)
    }

    // ── Gitflow ────────────────────────────────────────────────────────────

    /// La configuración de gitflow del repo, si se inicializó.
    pub fn gitflow_config(&self) -> Result<Option<GitflowConfig>> {
        let (code, out) = self.run_code(&["config", "--get-regexp", r"^gitflow\."])?;
        if code != Some(0) {
            return Ok(None);
        }
        let get = |key: &str| {
            out.stdout.lines().find_map(|line| {
                let (k, v) = line.split_once(' ').unwrap_or((line, ""));
                k.eq_ignore_ascii_case(key).then(|| v.trim().to_owned())
            })
        };
        let (Some(main), Some(develop)) = (get(CONFIG_KEYS[0]), get(CONFIG_KEYS[1])) else {
            return Ok(None);
        };
        let defaults = GitflowConfig::default();
        Ok(Some(GitflowConfig {
            main,
            develop,
            feature: get(CONFIG_KEYS[2]).unwrap_or(defaults.feature),
            release: get(CONFIG_KEYS[3]).unwrap_or(defaults.release),
            hotfix: get(CONFIG_KEYS[4]).unwrap_or(defaults.hotfix),
            version_tag: get(CONFIG_KEYS[5]).unwrap_or_default(),
        }))
    }

    fn require_gitflow(&self) -> Result<GitflowConfig> {
        self.gitflow_config()?
            .ok_or_else(|| GitError::Backend("gitflow no está inicializado".into()))
    }

    /// Guarda la configuración y crea la rama de integración desde la de
    /// producción si no existe.
    pub fn gitflow_init(&self, config: &GitflowConfig) -> Result<CmdOutput> {
        self.check_branch_name(&config.main)?;
        self.check_branch_name(&config.develop)?;
        if config.main == config.develop {
            return Err(GitError::Backend(
                "las ramas de producción e integración deben ser distintas".into(),
            ));
        }
        if !self.branch_exists(&config.main) {
            return Err(GitError::Backend(format!(
                "no existe la rama {}",
                config.main
            )));
        }
        let values = [
            &config.main,
            &config.develop,
            &config.feature,
            &config.release,
            &config.hotfix,
            &config.version_tag,
        ];
        for (key, value) in CONFIG_KEYS.iter().zip(values) {
            self.run(&["config", "--end-of-options", key, value], None)?;
        }
        if !self.branch_exists(&config.develop) {
            self.run(
                &["branch", "--end-of-options", &config.develop, &config.main],
                None,
            )?;
        }
        Ok(CmdOutput::default())
    }

    /// Crea la rama `<prefijo><name>` desde su base y cambia a ella.
    pub fn gitflow_start(&self, kind: FlowKind, name: &str) -> Result<CmdOutput> {
        let config = self.require_gitflow()?;
        let branch = format!("{}{}", kind.prefix(&config), name.trim());
        self.check_branch_name(&branch)?;
        self.run(
            &[
                "switch",
                "-q",
                "-c",
                &branch,
                "--end-of-options",
                kind.base(&config),
            ],
            None,
        )
    }

    /// Termina `<prefijo><name>`: una feature se fusiona en integración; una
    /// release o un hotfix, en producción (con un tag) y en integración. Cada
    /// paso ya hecho se salta. Si un paso se detiene por conflictos, queda
    /// apuntado: al continuar ese merge o rebase, [`GitCli::gitflow_resume`]
    /// sigue con el resto.
    pub fn gitflow_finish(
        &self,
        kind: FlowKind,
        name: &str,
        options: &FinishOptions,
    ) -> Result<CmdOutput> {
        let result = self.gitflow_finish_steps(kind, name, options);
        match &result {
            Ok(_) => self.gitflow_forget(),
            Err(_) if self.sequence_in_progress() => {
                if let Ok(dir) = self.git_dir() {
                    let pending = PendingFinish {
                        kind,
                        name: name.trim().to_owned(),
                        options: options.clone(),
                    };
                    let _ = std::fs::write(dir.join(PENDING_FILE), pending.encode());
                }
            }
            Err(_) => {}
        }
        result
    }

    /// El final de gitflow que se detuvo por conflictos, si lo hay.
    pub fn gitflow_pending(&self) -> Option<PendingFinish> {
        let dir = self.git_dir().ok()?;
        let text = std::fs::read_to_string(dir.join(PENDING_FILE)).ok()?;
        PendingFinish::decode(&text)
    }

    /// Olvida el final pendiente (al abortar la operación que lo detuvo).
    pub fn gitflow_forget(&self) {
        if let Ok(dir) = self.git_dir() {
            let _ = std::fs::remove_file(dir.join(PENDING_FILE));
        }
    }

    /// Sigue con el final de gitflow pendiente, si lo hay y ya no queda
    /// ninguna operación a medias.
    pub fn gitflow_resume(&self) -> Result<Option<CmdOutput>> {
        if self.sequence_in_progress() {
            return Ok(None);
        }
        let Some(pending) = self.gitflow_pending() else {
            return Ok(None);
        };
        self.gitflow_finish(pending.kind, &pending.name, &pending.options)
            .map(Some)
    }

    /// Hay un merge, rebase o cherry-pick a medias.
    fn sequence_in_progress(&self) -> bool {
        self.git_dir().is_ok_and(|dir| {
            [
                "MERGE_HEAD",
                "rebase-merge",
                "rebase-apply",
                "CHERRY_PICK_HEAD",
            ]
            .iter()
            .any(|f| dir.join(f).exists())
        })
    }

    fn gitflow_finish_steps(
        &self,
        kind: FlowKind,
        name: &str,
        options: &FinishOptions,
    ) -> Result<CmdOutput> {
        let config = self.require_gitflow()?;
        let name = name.trim();
        let branch = format!("{}{name}", kind.prefix(&config));
        let exists = self.branch_exists(&branch);
        let mut log = String::new();
        let mut step = |out: CmdOutput| {
            let text = out.combined();
            if !text.is_empty() {
                let _ = writeln!(log, "{text}");
            }
        };
        if kind == FlowKind::Feature {
            if exists && options.rebase {
                step(self.run(
                    &["rebase", "--end-of-options", &config.develop, &branch],
                    None,
                )?);
            }
            if exists {
                step(self.merge_into(&config.develop, &branch)?);
            }
        } else {
            let tag = format!("{}{name}", config.version_tag);
            if exists {
                step(self.merge_into(&config.main, &branch)?);
            }
            if !self.ref_exists(&format!("refs/tags/{tag}")) {
                let message = options
                    .tag_message
                    .clone()
                    .filter(|m| !m.trim().is_empty())
                    .unwrap_or_else(|| tag.clone());
                self.run(&["check-ref-format", &format!("refs/tags/{tag}")], None)?;
                step(self.run(
                    &[
                        "tag",
                        "-a",
                        "-m",
                        &message,
                        "--end-of-options",
                        &tag,
                        &config.main,
                    ],
                    None,
                )?);
            }
            let source = if exists { branch.clone() } else { tag };
            step(self.merge_into(&config.develop, &source)?);
        }
        if exists && options.delete_branch {
            step(self.run(&["branch", "-d", "--end-of-options", &branch], None)?);
        }
        Ok(CmdOutput {
            stdout: log,
            stderr: String::new(),
        })
    }

    /// Cambia a `into` y fusiona `source` sin avance rápido, salvo que ya
    /// esté dentro.
    fn merge_into(&self, into: &str, source: &str) -> Result<CmdOutput> {
        self.run(&["switch", "-q", "--end-of-options", into], None)?;
        if self.is_ancestor(source, into) {
            return Ok(CmdOutput::default());
        }
        let message = format!("Merge branch '{source}' into {into}");
        self.run(
            &[
                "merge",
                "--no-ff",
                "-m",
                &message,
                "--end-of-options",
                source,
            ],
            None,
        )
    }

    /// `ancestor` es antepasado de `of` (o el mismo commit).
    pub fn is_ancestor(&self, ancestor: &str, of: &str) -> bool {
        self.run_code(&["merge-base", "--is-ancestor", ancestor, of])
            .is_ok_and(|(code, _)| code == Some(0))
    }

    fn ref_exists(&self, name: &str) -> bool {
        self.run_code(&["rev-parse", "--verify", "--quiet", name])
            .is_ok_and(|(code, _)| code == Some(0))
    }

    fn branch_exists(&self, name: &str) -> bool {
        self.ref_exists(&format!("refs/heads/{name}"))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn pending_finishes_round_trip() {
        let pending = PendingFinish {
            kind: FlowKind::Release,
            name: "1.0".into(),
            options: FinishOptions {
                delete_branch: false,
                rebase: false,
                tag_message: Some("Versión\n\ncon cuerpo".into()),
            },
        };
        assert_eq!(PendingFinish::decode(&pending.encode()), Some(pending));
        assert_eq!(PendingFinish::decode("otra\nx\n1\n0\n"), None);
    }

    #[test]
    fn finishing_can_keep_the_branch() {
        let repo = TestRepo::new();
        repo.commit("a.txt", "a\n", "Inicio");
        let git = cli(&repo);
        git.gitflow_init(&GitflowConfig::default()).unwrap();
        git.gitflow_start(FlowKind::Feature, "x").unwrap();
        repo.commit("x.txt", "x\n", "X");
        let keep = FinishOptions {
            delete_branch: false,
            ..FinishOptions::default()
        };
        git.gitflow_finish(FlowKind::Feature, "x", &keep).unwrap();
        assert_eq!(repo.current_branch(), "develop");
        assert_eq!(repo.git(&["show", "develop:x.txt"]), "x");
        assert!(
            repo.git(&["branch", "--list", "feature/x"])
                .contains("feature/x")
        );
    }

    use super::*;
    use freekraken_test_support::TestRepo;
    use pretty_assertions::assert_eq;

    fn cli(repo: &TestRepo) -> GitCli {
        let mut git = GitCli::new(repo.path()).without_trash();
        for (key, value) in repo.isolated_env() {
            git = git.with_env(key, value);
        }
        git
    }

    #[test]
    fn sparse_checkout_is_enabled_edited_and_disabled() {
        let repo = TestRepo::new();
        repo.commit("raiz.txt", "r\n", "Raíz");
        repo.commit("docs/a.md", "a\n", "Docs");
        repo.commit("src/lib.rs", "l\n", "Src");
        let git = cli(&repo);
        assert_eq!(git.sparse_checkout().unwrap(), None);

        git.sparse_checkout_set(&["/docs/".into(), " ".into()])
            .unwrap();
        assert_eq!(git.sparse_checkout().unwrap(), Some(vec!["docs".into()]));
        assert!(repo.path().join("raiz.txt").exists());
        assert!(repo.path().join("docs/a.md").exists());
        assert!(!repo.path().join("src/lib.rs").exists());

        git.sparse_checkout_set(&["src".into()]).unwrap();
        assert!(repo.path().join("src/lib.rs").exists());
        assert!(!repo.path().join("docs/a.md").exists());

        // Un archivo que vuelve a aparecer fuera de las carpetas elegidas
        // se quita al reaplicar.
        repo.git(&["update-index", "--no-skip-worktree", "docs/a.md"]);
        repo.git(&["checkout", "--", "docs/a.md"]);
        assert!(repo.path().join("docs/a.md").exists());
        git.sparse_checkout_reapply().unwrap();
        assert!(!repo.path().join("docs/a.md").exists());
        assert!(repo.path().join("src/lib.rs").exists());

        git.sparse_checkout_disable().unwrap();
        assert_eq!(git.sparse_checkout().unwrap(), None);
        assert!(repo.path().join("docs/a.md").exists());
    }

    #[test]
    fn gitflow_inits_starts_and_finishes_a_feature() {
        let repo = TestRepo::new();
        repo.commit("a.txt", "a\n", "Inicio");
        let git = cli(&repo);
        assert_eq!(git.gitflow_config().unwrap(), None);
        assert!(git.gitflow_start(FlowKind::Feature, "x").is_err());

        let config = GitflowConfig::default();
        git.gitflow_init(&config).unwrap();
        assert_eq!(git.gitflow_config().unwrap(), Some(config));
        assert_eq!(repo.git(&["rev-parse", "develop"]), repo.head());

        git.gitflow_start(FlowKind::Feature, "login").unwrap();
        assert_eq!(repo.current_branch(), "feature/login");
        repo.commit("login.txt", "l\n", "Login");
        git.gitflow_finish(FlowKind::Feature, "login", &FinishOptions::default())
            .unwrap();
        assert_eq!(repo.current_branch(), "develop");
        assert_eq!(
            repo.git(&["log", "-1", "--format=%s"]),
            "Merge branch 'feature/login' into develop"
        );
        assert_ne!(
            repo.git_output(&["rev-parse", "--verify", "feature/login"])
                .status
                .code(),
            Some(0)
        );
        // `main` no cambia con una feature.
        assert_eq!(repo.git(&["log", "-1", "--format=%s", "main"]), "Inicio");
    }

    #[test]
    fn gitflow_release_and_hotfix_tag_main_and_merge_back() {
        let repo = TestRepo::new();
        repo.commit("a.txt", "a\n", "Inicio");
        let git = cli(&repo);
        let config = GitflowConfig {
            version_tag: "v".into(),
            ..GitflowConfig::default()
        };
        git.gitflow_init(&config).unwrap();

        git.gitflow_start(FlowKind::Release, "1.0").unwrap();
        assert_eq!(repo.current_branch(), "release/1.0");
        repo.commit("VERSION", "1.0\n", "Versión 1.0");
        let options = FinishOptions {
            tag_message: Some("Primera versión".into()),
            ..FinishOptions::default()
        };
        git.gitflow_finish(FlowKind::Release, "1.0", &options)
            .unwrap();
        assert_eq!(
            repo.git(&["tag", "-l", "-n1"]),
            "v1.0            Primera versión"
        );
        assert_eq!(repo.git(&["show", "main:VERSION"]), "1.0");
        assert_eq!(repo.git(&["show", "develop:VERSION"]), "1.0");
        assert_eq!(repo.current_branch(), "develop");

        // Un hotfix sale de main y vuelve a main y a develop.
        git.gitflow_start(FlowKind::Hotfix, "1.0.1").unwrap();
        assert_eq!(
            repo.git(&["rev-parse", "HEAD~0"]),
            repo.git(&["rev-parse", "main"])
        );
        repo.commit("VERSION", "1.0.1\n", "Arreglo");
        git.gitflow_finish(FlowKind::Hotfix, "1.0.1", &FinishOptions::default())
            .unwrap();
        assert_eq!(repo.git(&["show", "v1.0.1:VERSION"]), "1.0.1");
        assert_eq!(repo.git(&["show", "develop:VERSION"]), "1.0.1");
        // Repetir el final no hace nada (todo está hecho).
        git.gitflow_finish(FlowKind::Hotfix, "1.0.1", &FinishOptions::default())
            .unwrap();
    }

    #[test]
    fn a_finish_stopped_by_conflicts_resumes_after_resolving() {
        let repo = TestRepo::new();
        repo.commit("a.txt", "a\n", "Inicio");
        let git = cli(&repo);
        git.gitflow_init(&GitflowConfig::default()).unwrap();
        git.gitflow_start(FlowKind::Feature, "x").unwrap();
        repo.commit("a.txt", "feature\n", "En la feature");
        repo.checkout("develop");
        repo.commit("a.txt", "develop\n", "En develop");
        assert!(
            git.gitflow_finish(FlowKind::Feature, "x", &FinishOptions::default())
                .is_err()
        );
        assert!(git.has_conflicts().unwrap());
        let pending = git.gitflow_pending().unwrap();
        assert_eq!(pending.name, "x");
        assert_eq!(pending.kind, FlowKind::Feature);
        // Con el merge a medias no se retoma.
        assert!(git.gitflow_resume().unwrap().is_none());
        git.resolve_with(&["a.txt".into()], crate::ConflictSide::Theirs)
            .unwrap();
        git.sequence_continue(crate::Sequence::Merge).unwrap();
        assert!(git.gitflow_resume().unwrap().is_some());
        assert_eq!(git.gitflow_pending(), None);
        assert_eq!(repo.git(&["show", "develop:a.txt"]), "feature");
        assert_ne!(
            repo.git_output(&["rev-parse", "--verify", "feature/x"])
                .status
                .code(),
            Some(0)
        );
    }
}
