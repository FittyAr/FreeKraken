#![allow(clippy::unwrap_used, reason = "tests")]

use std::sync::{Arc, Mutex};

use freekraken_git::{FileStatus, RepoReader};
use freekraken_git_gix::GixRepo;
use freekraken_jj_cli::{
    Bookmark, Change, ChangedFile, JjBackend, JjCommand, JjSignature, JjSnapshot, OpEntry,
};
use freekraken_settings::DiffSettings;
use freekraken_test_support::TestRepo;
use gpui::{Entity, Focusable as _, TestAppContext, VisualTestContext};
use pretty_assertions::assert_eq;

use crate::{JjView, JjViewEvent, SelectNext};

/// Backend en memoria: devuelve un snapshot fijo y anota los comandos.
struct FakeBackend {
    root: std::path::PathBuf,
    snapshot: Mutex<JjSnapshot>,
    commands: Mutex<Vec<JjCommand>>,
    fail: Mutex<Option<String>>,
    /// Resoluciones guardadas: (revisión, ruta, contenido).
    resolutions: Mutex<Vec<(String, String, Vec<u8>)>>,
}

/// Conflicto de dos lados con la base, como lo da jj con las marcas de git.
const CONFLICT: &str =
    "uno\n<<<<<<< Side #1\ndos\n||||||| Base\nbase\n=======\nDOS\n>>>>>>> Side #2\n";

impl JjBackend for FakeBackend {
    fn root(&self) -> &std::path::Path {
        &self.root
    }

    fn snapshot(&self, _: Option<&str>, _: usize) -> freekraken_jj_cli::Result<JjSnapshot> {
        Ok(self.snapshot.lock().unwrap().clone())
    }

    fn description(&self, revision: &str) -> freekraken_jj_cli::Result<String> {
        let snapshot = self.snapshot.lock().unwrap();
        // `x-` es el padre de `x`.
        let commit = revision.strip_suffix('-').map_or_else(
            || revision.to_owned(),
            |child| {
                snapshot
                    .change_by_commit(child)
                    .and_then(|c| c.parents.first().cloned())
                    .unwrap_or_default()
            },
        );
        Ok(snapshot
            .change_by_commit(&commit)
            .map_or_default(|c| c.description.clone()))
    }

    fn changed_files(&self, _: &str) -> freekraken_jj_cli::Result<Vec<ChangedFile>> {
        Ok(vec![
            ChangedFile {
                path: "a.txt".into(),
                source: None,
                status: FileStatus::Modified,
            },
            ChangedFile {
                path: "b.txt".into(),
                source: None,
                status: FileStatus::Added,
            },
        ])
    }

    fn conflicted_files(&self, _: &str) -> freekraken_jj_cli::Result<Vec<String>> {
        Ok(vec!["a.txt".into()])
    }

    fn conflict_text(&self, _: &str, _: &str) -> freekraken_jj_cli::Result<String> {
        Ok(CONFLICT.into())
    }

    fn write_resolution(
        &self,
        revision: &str,
        path: &str,
        content: &[u8],
    ) -> freekraken_jj_cli::Result<String> {
        if let Some(stderr) = self.fail.lock().unwrap().take() {
            return Err(freekraken_jj_cli::JjError::Command {
                command: "x".into(),
                code: Some(1),
                stderr,
            });
        }
        self.resolutions
            .lock()
            .unwrap()
            .push((revision.into(), path.into(), content.to_vec()));
        Ok("resuelto".into())
    }

    fn execute(&self, command: &JjCommand) -> freekraken_jj_cli::Result<String> {
        if let Some(stderr) = self.fail.lock().unwrap().take() {
            return Err(freekraken_jj_cli::JjError::Command {
                command: "x".into(),
                code: Some(1),
                stderr,
            });
        }
        self.commands.lock().unwrap().push(command.clone());
        Ok("hecho".into())
    }
}

fn change(id: char, commit: &str, parents: &[&str], description: &str) -> Change {
    Change {
        change_id: id.to_string().repeat(32),
        short_id: id.to_string().repeat(8),
        commit_id: commit.to_owned(),
        parents: parents.iter().map(|p| (*p).to_owned()).collect(),
        description: description.to_owned(),
        author: JjSignature {
            name: "Ana".into(),
            email: "ana@example.com".into(),
            time: 0,
        },
        ..Change::default()
    }
}

/// Un repo Git real (para el diff) y un snapshot jj con dos changes sobre
/// sus commits.
fn sample() -> (TestRepo, Arc<FakeBackend>) {
    let repo = TestRepo::new();
    let base = repo.commit("a.txt", "uno\n", "Base");
    let head = repo.commit("a.txt", "uno\ndos\n", "Cabeza");
    let mut wc = change('z', head.trim(), &[base.trim()], "Trabajo\n\nCuerpo\n");
    wc.working_copy = true;
    let mut parent = change('k', base.trim(), &[], "Base\n");
    parent.bookmarks = vec!["main".into()];
    let snapshot = JjSnapshot {
        changes: vec![wc, parent],
        operations: vec![
            OpEntry {
                id: "op2".into(),
                description: "describe commit".into(),
                current: true,
                ..OpEntry::default()
            },
            OpEntry {
                id: "op1".into(),
                description: "add workspace".into(),
                ..OpEntry::default()
            },
        ],
        bookmarks: vec![Bookmark {
            name: "main".into(),
            target: Some(base.trim().to_owned()),
            ..Bookmark::default()
        }],
    };
    let backend = Arc::new(FakeBackend {
        root: repo.path().to_path_buf(),
        snapshot: Mutex::new(snapshot),
        commands: Mutex::default(),
        fail: Mutex::default(),
        resolutions: Mutex::default(),
    });
    (repo, backend)
}

fn open<'a>(
    cx: &'a mut TestAppContext,
    repo: &TestRepo,
    backend: &Arc<FakeBackend>,
) -> (Entity<JjView>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        freekraken_ui::init(cx);
        freekraken_diff_view::init(cx);
        crate::init(cx);
    });
    let reader: Arc<dyn RepoReader> = Arc::new(GixRepo::discover(repo.path()).unwrap());
    let backend: Arc<dyn JjBackend> = backend.clone();
    let (view, cx) = cx.add_window_view(move |window, cx| {
        JjView::new(backend, reader, DiffSettings::default(), window, cx)
    });
    cx.run_until_parked();
    (view, cx)
}

#[gpui::test]
fn loads_changes_and_selects_the_working_copy(cx: &mut TestAppContext) {
    let (repo, backend) = sample();
    let (view, cx) = open(cx, &repo, &backend);
    view.read_with(cx, |v, cx| {
        assert!(!v.is_loading());
        assert_eq!(v.snapshot().changes.len(), 2);
        let selected = v.selected_change().unwrap();
        assert!(selected.working_copy);
        assert_eq!(v.files().unwrap().len(), 2);
        assert_eq!(v.undo_label(), Some("describe commit"));
        assert_eq!(
            v.description.read(cx).value().to_string(),
            "Trabajo\n\nCuerpo"
        );
    });

    // Flecha abajo elige el padre.
    view.update_in(cx, |v, window, cx| window.focus(&v.focus_handle(cx), cx));
    cx.dispatch_action(SelectNext);
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.selected_change().unwrap().bookmarks, vec!["main"]);
    });
}

#[gpui::test]
fn files_open_in_the_embedded_diff(cx: &mut TestAppContext) {
    let (repo, backend) = sample();
    let (view, cx) = open(cx, &repo, &backend);
    view.update_in(cx, |v, window, cx| v.open_diff("a.txt", window, cx));
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        let diff = v.diff().read(cx);
        assert!(diff.is_open());
        assert_eq!(diff.file_diff().unwrap().additions(), 1);
        assert_eq!(diff.target().unwrap().files.len(), 2);
    });
}

#[gpui::test]
fn operations_run_one_at_a_time_and_report(cx: &mut TestAppContext) {
    let (repo, backend) = sample();
    let (view, cx) = open(cx, &repo, &backend);
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &JjViewEvent, _| {
            sink.lock().unwrap().push(event.clone());
        })
        .detach();
    });

    view.update_in(cx, |v, window, cx| {
        v.new_change(window, cx);
        // Con una operación en curso, la segunda se ignora.
        v.edit_selected(window, cx);
        assert!(v.running().is_some());
    });
    cx.run_until_parked();
    let head = repo.head();
    assert_eq!(
        *backend.commands.lock().unwrap(),
        vec![JjCommand::New {
            parents: vec![head],
            message: None
        }]
    );
    let events = events.lock().unwrap().clone();
    assert_eq!(events.len(), 1);
    assert!(matches!(
        &events[0],
        JjViewEvent::OperationFinished { result: Ok(_), .. }
    ));
    view.read_with(cx, |v, _| assert!(v.running().is_none()));
}

#[gpui::test]
fn squash_combines_descriptions_without_an_editor(cx: &mut TestAppContext) {
    let (repo, backend) = sample();
    let (view, cx) = open(cx, &repo, &backend);
    view.update_in(cx, |v, window, cx| v.squash_selected(false, window, cx));
    cx.run_until_parked();
    let commands = backend.commands.lock().unwrap().clone();
    let JjCommand::Squash { into, message, .. } = &commands[0] else {
        panic!("se esperaba un squash: {commands:?}");
    };
    assert_eq!(*into, None);
    assert_eq!(message.as_deref(), Some("Base\n\nTrabajo\n\nCuerpo\n"));
}

#[gpui::test]
fn destructive_operations_ask_first_and_undo_enables_redo(cx: &mut TestAppContext) {
    let (repo, backend) = sample();
    let (view, cx) = open(cx, &repo, &backend);
    view.update_in(cx, |v, _, cx| v.abandon_selected(cx));
    cx.run_until_parked();
    assert!(backend.commands.lock().unwrap().is_empty());
    view.update_in(cx, JjView::accept_confirm);
    cx.run_until_parked();
    assert!(matches!(
        backend.commands.lock().unwrap().last(),
        Some(JjCommand::Abandon { .. })
    ));

    view.update_in(cx, JjView::undo);
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(v.redo_available()));
    assert_eq!(
        backend.commands.lock().unwrap().last(),
        Some(&JjCommand::Undo)
    );
}

#[gpui::test]
fn errors_from_jj_are_shown(cx: &mut TestAppContext) {
    let (repo, backend) = sample();
    let (view, cx) = open(cx, &repo, &backend);
    *backend.fail.lock().unwrap() = Some("Error: algo salió mal".into());
    view.update_in(cx, JjView::fetch);
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(
            v.error().map(ToString::to_string).as_deref(),
            Some("Error: algo salió mal")
        );
    });
}

#[gpui::test]
fn conflicts_are_resolved_three_ways_in_their_change(cx: &mut TestAppContext) {
    let (repo, backend) = sample();
    backend.snapshot.lock().unwrap().changes[0].conflict = true;
    let (view, cx) = open(cx, &repo, &backend);
    let revision = view.read_with(cx, |v, _| {
        assert_eq!(v.conflicted_files(), Some(&["a.txt".to_owned()][..]));
        v.selected_change().unwrap().revset().to_owned()
    });

    view.update_in(cx, |v, window, cx| v.open_conflict("a.txt", window, cx));
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        let tool = v.conflict_tool().read(cx);
        assert!(tool.is_open());
        // Un bloque, sin decidir; el resultado empieza con las marcas.
        assert_eq!(tool.counts(cx), (0, 1));
        assert_eq!(tool.resolved_text(cx), None);
    });

    // Cada lado del bloque y luego un retoque a mano del resultado.
    view.update_in(cx, |v, window, cx| {
        v.conflict_tool().update(cx, |tool, cx| {
            tool.resolve_all(freekraken_git::ConflictPick::Both, cx);
            tool.set_output("uno\ndos y DOS\n".into(), window, cx);
        });
    });
    cx.run_until_parked();
    let content = view.read_with(cx, |v, cx| v.conflict_tool().read(cx).resolved_text(cx));
    assert_eq!(content.as_deref(), Some("uno\ndos y DOS\n"));
    view.update_in(cx, |v, window, cx| {
        v.on_conflict_event(
            &freekraken_diff_view::ConflictEvent::Save {
                path: "a.txt".into(),
                content: content.unwrap(),
            },
            window,
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(
        *backend.resolutions.lock().unwrap(),
        vec![(
            revision.clone(),
            "a.txt".to_owned(),
            b"uno\ndos y DOS\n".to_vec()
        )]
    );
    view.read_with(cx, |v, cx| assert!(!v.conflict_tool().read(cx).is_open()));

    // Quedarse con un lado entero desde la herramienta usa `jj resolve`.
    view.update_in(cx, |v, window, cx| v.open_conflict("a.txt", window, cx));
    cx.run_until_parked();
    view.update_in(cx, |v, window, cx| {
        v.on_conflict_event(
            &freekraken_diff_view::ConflictEvent::TakeSide {
                path: "a.txt".into(),
                side: freekraken_diff_view::ConflictChoice::Theirs,
            },
            window,
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(
        backend.commands.lock().unwrap().last(),
        Some(&JjCommand::Resolve {
            revision,
            path: "a.txt".into(),
            side: freekraken_jj_cli::ResolveSide::Theirs,
        })
    );
    view.read_with(cx, |v, cx| assert!(!v.conflict_tool().read(cx).is_open()));
}

#[gpui::test]
fn a_failed_resolution_keeps_the_tool_open(cx: &mut TestAppContext) {
    let (repo, backend) = sample();
    backend.snapshot.lock().unwrap().changes[0].conflict = true;
    let (view, cx) = open(cx, &repo, &backend);
    view.update_in(cx, |v, window, cx| v.open_conflict("a.txt", window, cx));
    cx.run_until_parked();
    *backend.fail.lock().unwrap() = Some("Error: no".into());
    view.update_in(cx, |v, window, cx| {
        v.on_conflict_event(
            &freekraken_diff_view::ConflictEvent::Save {
                path: "a.txt".into(),
                content: "uno\n".into(),
            },
            window,
            cx,
        );
    });
    cx.run_until_parked();
    assert!(backend.resolutions.lock().unwrap().is_empty());
    view.read_with(cx, |v, cx| {
        assert!(
            v.conflict_tool().read(cx).is_open(),
            "lo editado no se pierde"
        );
        assert_eq!(
            v.error().map(ToString::to_string).as_deref(),
            Some("Error: no")
        );
    });
}
