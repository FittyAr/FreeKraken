use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use freekraken_git::{FileStatus, GitError, Head, LogQuery, Oid, RepoReader as _, WipSide};
use freekraken_test_support::TestRepo;
use pretty_assertions::assert_eq;

use super::GixRepo;

fn open(repo: &TestRepo) -> GixRepo {
    GixRepo::discover(repo.path()).unwrap()
}

fn oid(hex: &str) -> Oid {
    hex.parse().unwrap()
}

/// main con una rama `feature` mergeada y una rama `dev` sin mergear.
fn history() -> TestRepo {
    let repo = TestRepo::new();
    repo.commit("a.txt", "uno\n", "Primer commit");
    repo.branch("feature");
    repo.checkout("feature");
    repo.commit("b.txt", "feature\n", "Agrega b");
    repo.checkout("main");
    repo.commit("a.txt", "uno\ndos\n", "Amplía a");
    repo.merge("feature", "Merge feature");
    repo.branch("dev");
    repo.checkout("dev");
    repo.commit("c.txt", "dev\n", "Agrega c");
    repo.checkout("main");
    repo.tag("v1.0");
    repo
}

#[test]
fn discover_from_subfolder_and_reject_non_repos() {
    let repo = history();
    std::fs::create_dir_all(repo.path().join("sub/dir")).unwrap();
    let gix = GixRepo::discover(&repo.path().join("sub/dir")).unwrap();
    let info = gix.info();
    assert_eq!(
        info.workdir
            .as_deref()
            .map(Path::canonicalize)
            .transpose()
            .unwrap(),
        Some(repo.path().canonicalize().unwrap())
    );
    assert!(!info.is_bare);

    let empty = tempfile_dir();
    assert!(matches!(
        GixRepo::discover(empty.path()),
        Err(freekraken_git::GitError::NotARepo(_))
    ));
}

fn tempfile_dir() -> TestDir {
    TestDir::new()
}

/// Carpeta temporal sin `.git` (fuera de cualquier repo).
struct TestDir(std::path::PathBuf);

impl TestDir {
    fn new() -> Self {
        let base = std::env::temp_dir().join(format!(
            "freekraken-norepo-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&base).unwrap();
        Self(base)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn reads_branches_tags_and_head() {
    let repo = history();
    let refs = open(&repo).refs().unwrap();

    assert_eq!(
        refs.head,
        Head::Branch {
            name: "main".into(),
            oid: Some(oid(&repo.head())),
        }
    );
    let names: Vec<_> = refs
        .branches
        .iter()
        .map(|b| (b.name.as_str(), b.is_head))
        .collect();
    assert_eq!(
        names,
        vec![("dev", false), ("feature", false), ("main", true)]
    );
    assert_eq!(refs.tags.len(), 1);
    assert_eq!(refs.tags[0].name, "v1.0");
    assert_eq!(refs.tags[0].target, oid(&repo.head()));
    assert!(!refs.tags[0].annotated);
}

#[test]
fn reads_upstream_and_ahead_behind() {
    let remote = TestRepo::bare();
    let repo = history();
    repo.git(&["remote", "add", "origin", remote.path().to_str().unwrap()]);
    repo.git(&["push", "--quiet", "-u", "origin", "main"]);
    // `origin/HEAD` no cuenta como otra rama remota.
    repo.git(&["remote", "set-head", "origin", "main"]);
    repo.commit("a.txt", "uno\ndos\ntres\n", "Local sin publicar");

    let refs = open(&repo).refs().unwrap();
    let main = refs.branches.iter().find(|b| b.name == "main").unwrap();
    assert_eq!(main.upstream.as_deref(), Some("origin/main"));
    assert_eq!(main.ahead_behind, Some((1, 0)));
    assert_eq!(refs.remote_branches.len(), 1);
    assert_eq!(refs.remote_branches[0].short_name(), "origin/main");
    assert_eq!(refs.remotes[0].name, "origin");
    assert!(refs.remotes[0].url.is_some());
    assert_eq!(refs.remotes[0].default_branch.as_deref(), Some("main"));
}

/// Un remoto o un upstream puestos con el repo ya abierto se ven sin
/// volver a abrirlo.
#[test]
fn config_changes_are_seen_without_reopening() {
    let remote = TestRepo::bare();
    let repo = history();
    let gix = open(&repo);
    assert!(gix.refs().unwrap().remotes.is_empty());

    repo.git(&["remote", "add", "origin", remote.path().to_str().unwrap()]);
    repo.git(&["push", "--quiet", "-u", "origin", "main"]);
    let refs = gix.refs().unwrap();
    assert_eq!(refs.remotes.len(), 1);
    let main = refs.branches.iter().find(|b| b.name == "main").unwrap();
    assert_eq!(main.upstream.as_deref(), Some("origin/main"));

    repo.git(&["branch", "--unset-upstream", "main"]);
    let refs = gix.refs().unwrap();
    let main = refs.branches.iter().find(|b| b.name == "main").unwrap();
    assert_eq!(main.upstream, None);
}

#[test]
fn counts_commits_between_branches_and_reads_config() {
    let repo = history();
    let main = oid(&repo.git(&["rev-parse", "main"]));
    let dev = oid(&repo.git(&["rev-parse", "dev"]));
    let gix = open(&repo);
    // `dev` sale de main y suma un commit; main no avanzó después.
    assert_eq!(gix.ahead_behind(dev, main).unwrap(), (1, 0));
    assert_eq!(gix.ahead_behind(main, dev).unwrap(), (0, 1));

    repo.git(&["config", "branch.dev.freekrakenBase", "main"]);
    let gix = open(&repo);
    assert_eq!(
        gix.config_string("branch.dev.freekrakenBase").as_deref(),
        Some("main")
    );
    assert_eq!(gix.config_string("branch.main.freekrakenBase"), None);
}

#[test]
fn reads_stashes_newest_first() {
    let repo = history();
    let base = repo.head();
    repo.write("a.txt", "cambio 1\n");
    repo.git(&["stash", "push", "--quiet", "-m", "primero"]);
    repo.write("a.txt", "cambio 2\n");
    repo.git(&["stash", "push", "--quiet", "-m", "segundo"]);

    let stashes = open(&repo).refs().unwrap().stashes;
    assert_eq!(stashes.len(), 2);
    assert_eq!(stashes[0].index, 0);
    assert!(stashes[0].message.contains("segundo"));
    assert!(stashes[1].message.contains("primero"));
    assert_eq!(stashes[0].base, oid(&base));
}

#[test]
fn log_matches_git_topo_order() {
    let repo = history();
    let expected: Vec<Oid> = repo
        .git(&["log", "--all", "--topo-order", "--format=%H"])
        .lines()
        .map(oid)
        .collect();

    let log = open(&repo)
        .log(&LogQuery::default(), &AtomicBool::new(false))
        .unwrap();
    let got: Vec<Oid> = log.iter().map(|c| c.oid).collect();
    assert_eq!(got, expected);

    let merge = log.iter().find(|c| c.summary == "Merge feature").unwrap();
    assert!(merge.is_merge());
    assert_eq!(merge.author.name, "Ana Prueba");
    assert_eq!(merge.author.email, "ana@example.com");
}

#[test]
fn log_respects_limit_and_cancel() {
    let repo = history();
    let gix = open(&repo);
    let limited = gix
        .log(
            &LogQuery {
                limit: Some(2),
                ..LogQuery::default()
            },
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(limited.len(), 2);

    let cancelled = gix.log(&LogQuery::default(), &AtomicBool::new(true));
    assert!(matches!(
        cancelled,
        Err(freekraken_git::GitError::Cancelled)
    ));
}

#[test]
fn empty_repo_has_no_commits() {
    let repo = TestRepo::new();
    let gix = open(&repo);
    assert_eq!(
        gix.log(&LogQuery::default(), &AtomicBool::new(false))
            .unwrap(),
        vec![]
    );
    assert_eq!(
        gix.refs().unwrap().head,
        Head::Branch {
            name: "main".into(),
            oid: None
        }
    );
}

#[test]
fn commit_detail_lists_files_with_stats() {
    let repo = TestRepo::new();
    repo.commit("viejo.txt", "a\nb\nc\nd\ne\nf\n", "Base");
    repo.write("doc.md", "# Hola\n");
    repo.write("viejo.txt", "a\nb\nC\nd\ne\nf\ng\n");
    repo.git(&["add", "."]);
    let head =
        repo.commit_staged("Cambios\n\nCuerpo largo.\n\nCo-authored-by: Luis <luis@example.com>");

    let detail = open(&repo).commit_detail(oid(&head)).unwrap();
    assert_eq!(detail.info.summary, "Cambios");
    assert_eq!(
        detail.body,
        "Cuerpo largo.\n\nCo-authored-by: Luis <luis@example.com>"
    );
    assert_eq!(
        detail.info.co_authors,
        vec![freekraken_git::Person::new("Luis", "luis@example.com")]
    );
    let files: Vec<_> = detail
        .files
        .iter()
        .map(|f| (f.path.to_str().unwrap(), f.status, f.additions, f.deletions))
        .collect();
    assert_eq!(
        files,
        vec![
            ("doc.md", FileStatus::Added, 1, 0),
            ("viejo.txt", FileStatus::Modified, 2, 1),
        ]
    );
}

#[test]
fn detects_renames() {
    let repo = TestRepo::new();
    let body: String = (0..30).map(|n| format!("línea {n}\n")).collect();
    repo.commit("antes.rs", &body, "Base");
    repo.git(&["mv", "antes.rs", "despues.rs"]);
    let head = repo.commit_staged("Renombra");

    let detail = open(&repo).commit_detail(oid(&head)).unwrap();
    assert_eq!(detail.files.len(), 1);
    assert_eq!(detail.files[0].status, FileStatus::Renamed);
    assert_eq!(detail.files[0].path, Path::new("despues.rs"));
    assert_eq!(
        detail.files[0].old_path.as_deref(),
        Some(Path::new("antes.rs"))
    );
}

#[test]
fn file_diff_matches_git_diff_hunks() {
    let repo = TestRepo::new();
    let before: String = (1..=30).map(|n| format!("{n}\n")).collect();
    repo.commit("n.txt", &before, "Base");
    let after: String = (1..=30)
        .map(|n| match n {
            3 => "tres\n".to_owned(),
            25 => "veinticinco\n".to_owned(),
            n => format!("{n}\n"),
        })
        .collect();
    let head = repo.commit("n.txt", &after, "Cambia");

    let diff = open(&repo)
        .commit_file_diff(oid(&head), Path::new("n.txt"), 3)
        .unwrap();
    let headers: Vec<String> = diff
        .hunks
        .iter()
        .map(freekraken_git::Hunk::header)
        .collect();
    let git_headers: Vec<String> = repo
        .git(&["diff", "-U3", "HEAD~1", "HEAD", "--", "n.txt"])
        .lines()
        .filter(|l| l.starts_with("@@"))
        .map(|l| l.split(" @@").next().unwrap().to_owned() + " @@")
        .collect();
    assert_eq!(headers, git_headers);
    assert_eq!(diff.additions(), 2);
    assert_eq!(diff.deletions(), 2);
    assert!(!diff.binary);
}

#[test]
fn binary_files_have_no_hunks() {
    let repo = TestRepo::new();
    std::fs::write(repo.path().join("img.bin"), [0u8, 1, 2, 3, 0]).unwrap();
    repo.git(&["add", "."]);
    let head = repo.commit_staged("Binario");
    let gix = open(&repo);
    let diff = gix
        .commit_file_diff(oid(&head), Path::new("img.bin"), 3)
        .unwrap();
    assert!(diff.binary);
    assert!(diff.hunks.is_empty());
    assert_eq!(diff.new_size, 5);
    assert!(gix.commit_detail(oid(&head)).unwrap().files[0].binary);

    // El blob se puede leer para previsualizarlo, salvo que supere el límite.
    let blob = diff.new_blob.unwrap();
    assert_eq!(gix.blob(blob, 100).unwrap(), Some(vec![0u8, 1, 2, 3, 0]));
    assert_eq!(gix.blob(blob, 4).unwrap(), None);
    assert_eq!(diff.old_blob, None);
}

#[test]
fn full_context_diff_is_the_whole_file() {
    let repo = TestRepo::new();
    let before: String = (1..=40).map(|n| format!("{n}\n")).collect();
    repo.commit("n.txt", &before, "Base");
    let after = before.replacen("20\n", "veinte\n", 1);
    let head = repo.commit("n.txt", &after, "Cambia");
    let diff = open(&repo)
        .commit_file_diff(oid(&head), Path::new("n.txt"), freekraken_git::FULL_CONTEXT)
        .unwrap();
    assert_eq!(diff.hunks.len(), 1);
    assert_eq!(diff.hunks[0].lines.len(), 41);
    assert!(diff.to_patch().contains("@@ -1,40 +1,40 @@\n 1\n"));
}

#[test]
fn compare_two_commits_like_git_diff() {
    let repo = TestRepo::new();
    let base = repo.commit("a.txt", "uno\n", "Base");
    repo.commit("b.txt", "nuevo\n", "Añade b");
    let target = repo.commit("a.txt", "uno\ndos\n", "Cambia a");
    let gix = open(&repo);
    let files = gix.compare(oid(&base), oid(&target)).unwrap();
    let summary: Vec<_> = files
        .iter()
        .map(|f| {
            (
                f.path.display().to_string(),
                f.status,
                f.additions,
                f.deletions,
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            ("a.txt".to_owned(), FileStatus::Modified, 1, 0),
            ("b.txt".to_owned(), FileStatus::Added, 1, 0),
        ]
    );
    let expected = repo.git(&["diff", "--name-status", &base, &target]);
    assert_eq!(expected.trim(), "M\ta.txt\nA\tb.txt");

    let diff = gix
        .compare_file_diff(oid(&base), oid(&target), Path::new("a.txt"), 3)
        .unwrap();
    assert!(
        diff.to_patch().contains(" uno\n+dos\n"),
        "{}",
        diff.to_patch()
    );
    // Al revés, el archivo añadido aparece como borrado.
    let back = gix.compare(oid(&target), oid(&base)).unwrap();
    assert_eq!(back[1].status, FileStatus::Deleted);
}

#[test]
fn compare_commit_with_working_tree_like_git_diff() {
    let repo = TestRepo::new();
    let base = repo.commit("a.txt", "uno\n", "Base");
    repo.commit("borrado.txt", "adiós\n", "Añade borrado");
    repo.commit("igual.txt", "igual\n", "Añade igual");
    repo.commit("b.txt", "be\n", "Añade b");
    // Cambios en disco, en el índice y otros que se anulan entre sí.
    repo.write("a.txt", "uno\ndos\n");
    std::fs::remove_file(repo.path().join("borrado.txt")).unwrap();
    repo.write("preparado.txt", "nuevo\n");
    repo.git(&["add", "preparado.txt"]);
    repo.write("b.txt", "be cambiado\n");
    repo.git(&["add", "b.txt"]);
    repo.write("b.txt", "be\n");
    repo.write("sin_seguir.txt", "no cuenta\n");

    let gix = open(&repo);
    let files = gix.compare(oid(&base), Oid::ZERO).unwrap();
    let summary: Vec<_> = files
        .iter()
        .map(|f| {
            (
                f.path.display().to_string(),
                f.status,
                f.additions,
                f.deletions,
            )
        })
        .collect();
    let expected = repo.git(&["diff", "--name-status", &base]);
    assert_eq!(
        expected.trim(),
        "M\ta.txt\nA\tb.txt\nA\tigual.txt\nA\tpreparado.txt"
    );
    assert_eq!(
        summary,
        [
            ("a.txt".to_owned(), FileStatus::Modified, 1, 0),
            ("b.txt".to_owned(), FileStatus::Added, 1, 0),
            ("igual.txt".to_owned(), FileStatus::Added, 1, 0),
            ("preparado.txt".to_owned(), FileStatus::Added, 1, 0),
        ]
    );

    // Desde HEAD: el borrado en disco cuenta y el cambio anulado en b no.
    let head = repo.head();
    let from_head = gix.compare(oid(&head), Oid::ZERO).unwrap();
    let names: Vec<_> = from_head
        .iter()
        .map(|f| (f.path.display().to_string(), f.status))
        .collect();
    assert_eq!(
        names,
        [
            ("a.txt".to_owned(), FileStatus::Modified),
            ("borrado.txt".to_owned(), FileStatus::Deleted),
            ("preparado.txt".to_owned(), FileStatus::Added),
        ]
    );

    let diff = gix
        .compare_file_diff(oid(&base), Oid::ZERO, Path::new("a.txt"), 3)
        .unwrap();
    assert_eq!(diff.status, FileStatus::Modified);
    assert!(
        diff.to_patch().contains(" uno\n+dos\n"),
        "{}",
        diff.to_patch()
    );
    assert_eq!(diff.new_blob, None);
    let staged = gix
        .compare_file_diff(oid(&base), Oid::ZERO, Path::new("preparado.txt"), 3)
        .unwrap();
    assert!(staged.new_blob.is_some());
    assert!(matches!(
        gix.compare_file_diff(oid(&base), Oid::ZERO, Path::new("sin_seguir.txt"), 3),
        Err(GitError::ObjectNotFound(_))
    ));
}

#[test]
fn huge_files_are_flagged_instead_of_diffed() {
    let repo = TestRepo::new();
    let line = "x".repeat(1023) + "\n";
    let big = line.repeat(9 * 1024);
    repo.commit("grande.txt", &big, "Grande");
    let head = repo.commit("grande.txt", &(big.clone() + "fin\n"), "Más");
    let gix = open(&repo);
    let diff = gix
        .commit_file_diff(oid(&head), Path::new("grande.txt"), 3)
        .unwrap();
    assert!(diff.too_large);
    assert!(!diff.binary);
    assert!(diff.hunks.is_empty());
    assert!(diff.new_size > 9 * 1024 * 1024);
    assert!(gix.commit_detail(oid(&head)).unwrap().files[0].binary);
}

#[test]
fn status_counts_each_kind() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    repo.commit("b.txt", "b\n", "Otro");
    repo.write("a.txt", "modificado\n");
    repo.write("nuevo.txt", "nuevo\n");
    repo.write("b.txt", "stageado\n");
    repo.git(&["add", "b.txt"]);

    let status = open(&repo).status(&AtomicBool::new(false)).unwrap();
    assert_eq!(status.staged, 1);
    assert_eq!(status.unstaged, 1);
    assert_eq!(status.untracked, 1);
    assert_eq!(status.conflicted, 0);
}

#[test]
fn lists_linked_worktrees() {
    let repo = history();
    let wt = repo.path().with_extension("wt");
    repo.git(&["worktree", "add", "--quiet", wt.to_str().unwrap(), "dev"]);
    let worktrees = open(&repo).refs().unwrap().worktrees;
    let _ = std::fs::remove_dir_all(&wt);

    assert_eq!(worktrees.len(), 2);
    assert!(worktrees[0].is_main);
    assert_eq!(worktrees[0].branch.as_deref(), Some("main"));
    assert_eq!(worktrees[1].branch.as_deref(), Some("dev"));
}

#[test]
fn file_history_follows_renames_like_git() {
    let repo = TestRepo::new();
    repo.commit("otro.txt", "x\n", "Otro archivo");
    let body: String = (1..=20).map(|n| format!("línea {n}\n")).collect();
    repo.commit("viejo.txt", &body, "Crea viejo");
    repo.commit("viejo.txt", &(body.clone() + "más\n"), "Edita viejo");
    repo.git(&["mv", "viejo.txt", "nuevo.txt"]);
    repo.commit_staged("Renombra");
    repo.commit("otro.txt", "y\n", "No toca el archivo");
    let head = repo.commit("nuevo.txt", &(body + "más\nfin\n"), "Edita nuevo");

    let history = open(&repo)
        .file_history(oid(&head), Path::new("nuevo.txt"), &AtomicBool::new(false))
        .unwrap();
    let ours: Vec<String> = history.iter().map(|r| r.commit.oid.to_string()).collect();
    let git: Vec<String> = repo
        .git(&["log", "--follow", "--format=%H", "--", "nuevo.txt"])
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(ours, git);
    let shape: Vec<(&str, FileStatus)> = history
        .iter()
        .map(|r| (r.path.to_str().unwrap(), r.status))
        .collect();
    assert_eq!(
        shape,
        vec![
            ("nuevo.txt", FileStatus::Modified),
            ("nuevo.txt", FileStatus::Renamed),
            ("viejo.txt", FileStatus::Modified),
            ("viejo.txt", FileStatus::Added),
        ]
    );
}

#[test]
fn blame_matches_git_blame() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "uno\ndos\ntres\n", "Base");
    repo.commit("a.txt", "uno\nDOS\ntres\ncuatro\n", "Cambia");
    let head = repo.head();

    let blame = open(&repo).blame(oid(&head), Path::new("a.txt")).unwrap();
    assert_eq!(blame.lines, vec!["uno", "DOS", "tres", "cuatro"]);
    let ours: Vec<String> = (1..=4)
        .map(|line| blame.commit_of_line(line).unwrap().oid.to_string())
        .collect();
    let git: Vec<String> = repo
        .git(&["blame", "--porcelain", "a.txt"])
        .lines()
        .filter(|l| {
            l.len() > 40
                && l.as_bytes()[40] == b' '
                && l[..40].bytes().all(|b| b.is_ascii_hexdigit())
        })
        .map(|l| l[..40].to_owned())
        .collect();
    assert_eq!(ours, git);
    assert_eq!(blame.commits.len(), 2);
    assert_eq!(blame.commits[0].summary, "Cambia");
}

#[test]
fn blame_of_missing_file_is_not_found() {
    let repo = TestRepo::new();
    let head = repo.commit("a.txt", "a\n", "Base");
    let err = open(&repo)
        .blame(oid(&head), Path::new("no.txt"))
        .unwrap_err();
    assert!(matches!(err, GitError::ObjectNotFound(_)));
}

#[test]
fn authors_come_from_history_and_mailmap() {
    use freekraken_git::Person;

    let repo = TestRepo::new();
    repo.git(&["config", "user.name", "Ana Prueba"]);
    repo.git(&["config", "user.email", "ana@example.com"]);
    repo.commit("a.txt", "1\n", "Base");
    let by = |author: &str, message: &str| {
        repo.git(&[
            "commit",
            "--quiet",
            "--allow-empty",
            "--author",
            author,
            "-m",
            message,
        ]);
    };
    by("Luis <luis@viejo.test>", "Uno");
    by("Luis Pérez <luis@example.com>", "Dos");
    by(
        "Eva <eva@example.com>",
        "Tres\n\nCo-authored-by: Bruno <bruno@example.com>",
    );
    // El .mailmap une los dos correos de Luis y añade a alguien sin commits.
    repo.write(
        ".mailmap",
        "Luis Pérez <luis@example.com> <luis@viejo.test>\nZoe Ramos <zoe@example.com> <zoe@otro.test>\n",
    );

    let people = open(&repo).authors(100, &AtomicBool::new(false)).unwrap();
    assert_eq!(
        people,
        vec![
            Person::new("Luis Pérez", "luis@example.com"),
            Person::new("Bruno", "bruno@example.com"),
            Person::new("Eva", "eva@example.com"),
            Person::new("Zoe Ramos", "zoe@example.com"),
        ]
    );
}

/// Historial con varias ramas, merges y fechas distintas (y algún reloj
/// desfasado), para comparar el orden con el de git.
fn branchy_history() -> TestRepo {
    let repo = TestRepo::new();
    let mut when = 1_700_000_000u64;
    let mut commit = |file: &str, text: &str, message: &str, skew: i64| {
        when += 100;
        let date = format!("@{} +0000", when.saturating_add_signed(skew));
        repo.write(file, text);
        repo.git(&["add", "--all"]);
        let env_date = [
            ("GIT_AUTHOR_DATE", date.clone()),
            ("GIT_COMMITTER_DATE", date),
        ];
        let mut cmd = std::process::Command::new("git");
        cmd.args(["commit", "--quiet", "-m", message])
            .current_dir(repo.path())
            .envs(repo.isolated_env())
            .envs(env_date);
        assert!(cmd.status().unwrap().success());
    };
    commit("a", "1", "base", 0);
    repo.branch("f1");
    repo.branch("f2");
    commit("a", "2", "main 2", 0);
    repo.checkout("f1");
    commit("b", "1", "f1 1", 0);
    commit("b", "2", "f1 2 (reloj atrasado)", -10_000);
    repo.checkout("f2");
    commit("c", "1", "f2 1", 0);
    repo.checkout("main");
    commit("a", "3", "main 3", 0);
    repo.merge("f1", "Merge f1");
    repo.checkout("f2");
    commit("c", "2", "f2 2", 0);
    repo.checkout("main");
    repo.merge("f2", "Merge f2");
    repo.tag("v1");
    repo.branch("dev");
    repo.checkout("dev");
    commit("d", "1", "dev 1", 0);
    repo.checkout("main");
    repo
}

fn git_topo_order(repo: &TestRepo) -> Vec<Oid> {
    repo.git(&["log", "--all", "--topo-order", "--format=%H"])
        .lines()
        .map(oid)
        .collect()
}

fn our_topo_order(repo: &TestRepo) -> Vec<Oid> {
    open(repo)
        .log(&LogQuery::default(), &AtomicBool::new(false))
        .unwrap()
        .iter()
        .map(|c| c.oid)
        .collect()
}

#[test]
fn topo_order_matches_git_with_and_without_commit_graph() {
    let repo = branchy_history();
    assert!(!open(&repo).has_commit_graph());
    assert_eq!(our_topo_order(&repo), git_topo_order(&repo));

    repo.git(&["commit-graph", "write", "--reachable"]);
    assert!(open(&repo).has_commit_graph());
    assert_eq!(our_topo_order(&repo), git_topo_order(&repo));

    // Commits posteriores al commit-graph: se leen del almacén de objetos.
    repo.commit("e", "1", "después del grafo");
    repo.branch("tarde");
    repo.checkout("tarde");
    repo.commit("e", "2", "rama tardía");
    repo.checkout("main");
    repo.merge("dev", "Merge dev");
    assert_eq!(our_topo_order(&repo), git_topo_order(&repo));

    // Con límite, el prefijo del mismo orden.
    let limited = open(&repo)
        .log(
            &LogQuery {
                limit: Some(5),
                ..LogQuery::default()
            },
            &AtomicBool::new(false),
        )
        .unwrap();
    let expected = git_topo_order(&repo);
    assert_eq!(
        limited.iter().map(|c| c.oid).collect::<Vec<_>>(),
        expected[..5].to_vec()
    );
}

#[test]
fn quick_first_page_is_topological_within_the_window() {
    let repo = branchy_history();
    let gix = open(&repo);
    let query = |limit| LogQuery {
        limit: Some(limit),
        ..LogQuery::default()
    };
    let cancel = AtomicBool::new(false);

    // Sin commit-graph y con más historial que la página: aproximada.
    let (page, exact) = gix.log_quick(&query(6), &cancel).unwrap();
    assert!(!exact);
    assert_eq!(page.len(), 6);
    let rows: std::collections::HashMap<Oid, usize> =
        page.iter().enumerate().map(|(i, c)| (c.oid, i)).collect();
    for (ix, commit) in page.iter().enumerate() {
        for parent in &commit.parents {
            if let Some(&p) = rows.get(parent) {
                assert!(p > ix, "un padre sale antes que su hijo");
            }
        }
    }
    // Los commits de la ventana son los más recientes por fecha.
    let newest: std::collections::HashSet<Oid> = repo
        .git(&["log", "--all", "--date-order", "-n", "6", "--format=%H"])
        .lines()
        .map(oid)
        .collect();
    assert_eq!(
        rows.keys()
            .copied()
            .collect::<std::collections::HashSet<_>>(),
        newest
    );

    // Si cabe entero, el orden es el exacto.
    let (all, exact) = gix.log_quick(&query(100), &cancel).unwrap();
    assert!(exact);
    assert_eq!(
        all.iter().map(|c| c.oid).collect::<Vec<_>>(),
        git_topo_order(&repo)
    );

    // Con commit-graph, siempre el exacto.
    repo.git(&["commit-graph", "write", "--reachable"]);
    let (page, exact) = open(&repo).log_quick(&query(6), &cancel).unwrap();
    assert!(exact);
    assert_eq!(
        page.iter().map(|c| c.oid).collect::<Vec<_>>(),
        git_topo_order(&repo)[..6].to_vec()
    );
}

#[test]
fn deep_search_reads_messages_and_paths() {
    use freekraken_git::CommitQuery;

    let repo = TestRepo::new();
    repo.git(&["config", "user.email", "yo@example.com"]);
    let a = oid(&repo.commit(
        "src/lib.rs",
        "1\n",
        "Arregla el desbordamiento\n\nDetalle: overflow",
    ));
    let b = oid(&repo.commit("docs/guia.md", "1\n", "Documenta"));
    let gix = open(&repo);
    assert_eq!(gix.user_email().as_deref(), Some("yo@example.com"));

    let cancel = AtomicBool::new(false);
    let search = |q: &str| {
        let q = CommitQuery::parse_local(q);
        gix.search_commits(&[b, a], &q.deep, &cancel).unwrap()
    };
    assert_eq!(search("message:overflow"), vec![a]);
    assert_eq!(search("file:LIB.RS"), vec![a]);
    assert_eq!(search("file:docs/"), vec![b]);
    assert_eq!(search("file:src message:documenta"), Vec::<Oid>::new());
    assert_eq!(search("hola"), vec![b, a]);
}

#[test]
fn tree_paths_lists_files_without_folders() {
    let repo = TestRepo::new();
    repo.commit("src/lib.rs", "1\n", "Uno");
    repo.commit("README.md", "1\n", "Dos");
    let head = oid(&repo.commit("docs/guia/a.md", "1\n", "Tres"));
    let paths = open(&repo).tree_paths(head).unwrap();
    assert_eq!(
        paths,
        vec![
            PathBuf::from("README.md"),
            PathBuf::from("docs/guia/a.md"),
            PathBuf::from("src/lib.rs"),
        ]
    );
}

#[test]
fn submodule_changes_are_listed_and_described_without_reading_their_commits() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "uno\n", "Primer commit");
    let [base, ours, _] = repo.submodule_conflict("sub");
    let gix = open(&repo);
    let head = gix.refs().unwrap().head.oid().unwrap();

    // El detalle del commit lista el submódulo aunque su commit no exista
    // en este repo.
    let detail = gix.commit_detail(head).unwrap();
    let change = detail
        .files
        .iter()
        .find(|f| f.path == Path::new("sub"))
        .unwrap();
    assert_eq!(change.status, FileStatus::Modified);

    let diff = gix.commit_file_diff(head, Path::new("sub"), 3).unwrap();
    assert!(diff.submodule);
    assert!(diff.hunks.is_empty());
    assert_eq!(diff.old_blob, Some(oid(&base)));
    assert_eq!(diff.new_blob, Some(oid(&ours)));

    // El submódulo tiene sacado `ours` y no tiene cambios; uno nuevo lo
    // ensucia.
    let state = gix.submodule_state(Path::new("sub")).unwrap().unwrap();
    assert_eq!(state.head, Some(oid(&ours)));
    assert!(state.changes.is_clean());
    std::fs::write(repo.path().join("sub/nuevo.txt"), "x").unwrap();
    let state = gix.submodule_state(Path::new("sub")).unwrap().unwrap();
    assert!(!state.changes.is_clean());

    // Una carpeta sin repo no es un submódulo inicializado.
    std::fs::create_dir_all(repo.path().join("vacio")).unwrap();
    assert_eq!(gix.submodule_state(Path::new("vacio")).unwrap(), None);
}

#[test]
fn submodule_changes_in_the_wip_show_the_registered_and_checked_out_commits() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "uno\n", "Primer commit");
    let [base, ours, _] = repo.submodule_conflict("sub");
    let gix = open(&repo);

    // El submódulo saca otro commit: aparece sin preparar.
    repo.git(&["-C", "sub", "checkout", "--quiet", "--detach", &base]);
    let status = gix.working_status(&AtomicBool::new(false)).unwrap();
    assert!(
        status.unstaged.iter().any(|f| f.path == Path::new("sub")),
        "{status:?}"
    );
    let diff = gix
        .wip_file_diff(Path::new("sub"), WipSide::Unstaged, 3)
        .unwrap();
    assert!(diff.submodule);
    assert_eq!(diff.status, FileStatus::Modified);
    assert_eq!(diff.old_blob, Some(oid(&ours)));
    assert_eq!(diff.new_blob, Some(oid(&base)));
    assert!(diff.hunks.is_empty());

    // Al prepararlo, el lado preparado compara HEAD con el índice.
    repo.git(&["add", "sub"]);
    let diff = gix
        .wip_file_diff(Path::new("sub"), WipSide::Staged, 3)
        .unwrap();
    assert!(diff.submodule);
    assert_eq!(diff.old_blob, Some(oid(&ours)));
    assert_eq!(diff.new_blob, Some(oid(&base)));

    // Un archivo normal no se toma por submódulo.
    repo.write("a.txt", "dos\n");
    let diff = gix
        .wip_file_diff(Path::new("a.txt"), WipSide::Unstaged, 3)
        .unwrap();
    assert!(!diff.submodule);
    assert!(!diff.hunks.is_empty());
}

#[test]
fn prefetch_refs_and_notes_are_read() {
    let repo = TestRepo::new();
    let first = repo.commit("a.txt", "uno\n", "Primer commit");
    let second = repo.commit("a.txt", "dos\n", "Segundo commit");
    repo.git(&["update-ref", "refs/prefetch/remotes/origin/main", &first]);
    repo.git(&["notes", "add", "-m", "Revisado", &first]);
    repo.git(&[
        "notes",
        "--ref",
        "revision",
        "add",
        "-m",
        "Pendiente",
        &second,
    ]);
    let gix = open(&repo);

    let refs = gix.refs().unwrap();
    assert_eq!(refs.extra.prefetch.len(), 1);
    assert_eq!(refs.extra.prefetch[0].remote, "origin");
    assert_eq!(refs.extra.prefetch[0].name, "main");
    assert_eq!(refs.extra.prefetch[0].target, oid(&first));
    let mut notes: Vec<(String, Vec<Oid>)> = refs
        .extra
        .notes
        .iter()
        .map(|n| (n.name.clone(), n.annotated.clone()))
        .collect();
    notes.sort();
    assert_eq!(
        notes,
        vec![
            ("commits".to_owned(), vec![oid(&first)]),
            ("revision".to_owned(), vec![oid(&second)]),
        ]
    );

    let detail = gix.commit_detail(oid(&first)).unwrap();
    assert_eq!(detail.notes.len(), 1);
    assert_eq!(detail.notes[0].notes_ref, "commits");
    assert_eq!(detail.notes[0].text, "Revisado");
    assert_eq!(
        gix.commit_detail(oid(&second)).unwrap().notes[0].text,
        "Pendiente"
    );

    // Las etiquetas: la de prefetch en su commit, la de notes en el anotado.
    let labels = refs.extra_labels();
    let names = |o: &str| {
        labels[&oid(o)]
            .iter()
            .map(|l| l.name.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&first), ["prefetch/origin/main", "notes"]);
    assert_eq!(names(&second), ["notes/revision"]);
}

#[test]
fn a_submodule_knows_its_superproject() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "uno\n", "Primer commit");
    repo.submodule_conflict("sub");
    let parent = super::superproject(&repo.path().join("sub")).unwrap();
    assert_eq!(
        dunce::canonicalize(parent).unwrap(),
        dunce::canonicalize(repo.path()).unwrap()
    );
    // El repo padre no es submódulo de nada, y una carpeta normal tampoco.
    assert_eq!(super::superproject(repo.path()), None);
    std::fs::create_dir_all(repo.path().join("docs")).unwrap();
    assert_eq!(super::superproject(&repo.path().join("docs")), None);
}
