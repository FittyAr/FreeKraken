use std::collections::BTreeMap;
use std::time::Duration;

use futures::StreamExt as _;
use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;
use crate::call::Target;
use crate::panel::PanelEvent;

fn setup(dir: &Path, perms: &[&str]) -> Setup {
    Setup {
        name: "test".into(),
        version: "1.0.0".into(),
        dir: dir.to_path_buf(),
        policy: Policy {
            granted: perms.iter().map(|p| p.parse().unwrap()).collect(),
            ..Policy::default()
        },
        texts: Texts::default(),
        locale: "es".into(),
        settings: BTreeMap::new(),
        panels: vec!["main".into()],
        limits: Limits {
            call_timeout: Duration::from_millis(300),
            memory: 16 * 1024 * 1024,
            io_timeout: Duration::from_secs(5),
        },
        events: None,
    }
}

fn load(perms: &[&str], source: &str) -> Result<Runtime, String> {
    let dir = tempfile::tempdir().unwrap();
    Runtime::load_source(setup(dir.path(), perms), source)
}

fn command(runtime: &Runtime, repo: Option<&Path>) -> Result<Reply, String> {
    runtime.call(
        &Call::Command {
            id: "go".into(),
            target: Target::Palette,
        },
        &CallContext {
            repo: repo.map(Path::to_path_buf),
        },
    )
}

/// Plugin con un solo comando `go` que ejecuta `body`.
fn with_command(perms: &[&str], body: &str) -> Runtime {
    load(
        perms,
        &format!("return {{ commands = {{ go = function(ctx) {body} end }} }}"),
    )
    .unwrap()
}

#[test]
fn dangerous_globals_are_missing() {
    let runtime = with_command(
        &[],
        "assert(io == nil and os == nil and package == nil and debug == nil)
         assert(load == nil and dofile == nil and loadfile == nil)
         assert(string.dump == nil and collectgarbage == nil)
         assert(string.format('%d', 3) == '3' and math.max(1, 2) == 2)",
    );
    assert_eq!(command(&runtime, None), Ok(Reply::Done));
}

#[test]
fn main_must_return_a_table() {
    assert!(load(&[], "return 3").unwrap_err().contains("tabla"));
    assert!(load(&[], "this is not lua").is_err());
}

#[test]
fn infinite_loops_time_out() {
    let runtime = with_command(&[], "while true do end");
    let err = command(&runtime, None).unwrap_err();
    assert!(err.contains("tiempo"), "{err}");
    // Atrapar el error con pcall no sirve.
    let runtime = with_command(
        &[],
        "while true do pcall(function() while true do end end) end",
    );
    assert!(command(&runtime, None).unwrap_err().contains("tiempo"));
    // Tampoco un bucle en `setup` o al cargar.
    assert!(
        load(&[], "while true do end")
            .unwrap_err()
            .contains("tiempo")
    );
}

#[test]
fn memory_is_limited() {
    let runtime = with_command(
        &[],
        "local t = {} for i = 1, 1e8 do t[i] = string.rep('x', 1024) .. i end",
    );
    assert!(command(&runtime, None).unwrap_err().contains("memoria"));
}

#[test]
fn require_only_loads_plugin_modules() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("lib")).unwrap();
    std::fs::write(dir.path().join("lib/util.lua"), "return { n = 7 }").unwrap();
    let source = "local u = require('lib.util')
        return { commands = { go = function() assert(u.n == 7 and require('lib.util') == u) end,
                              bad = function() require('../secret') end } }";
    let runtime = Runtime::load_source(setup(dir.path(), &[]), source).unwrap();
    assert_eq!(command(&runtime, None), Ok(Reply::Done));
    let bad = runtime.call(
        &Call::Command {
            id: "bad".into(),
            target: Target::Palette,
        },
        &CallContext::default(),
    );
    assert!(bad.unwrap_err().contains("no válido"));
}

#[test]
fn repo_needs_permission() {
    let repo = freekraken_test_support::TestRepo::new();
    repo.commit("a.txt", "a", "primero");
    let runtime = with_command(&[], "freekraken.repo.head()");
    assert!(
        command(&runtime, Some(repo.path()))
            .unwrap_err()
            .contains("repo:read")
    );

    let runtime = with_command(
        &["repo:read"],
        "local head = freekraken.repo.head()
         assert(head.branch ~= nil and not head.detached)
         local log = freekraken.repo.log(5)
         assert(#log == 1 and log[1].summary == 'primero')
         local st = freekraken.repo.status()
         assert(#st.staged == 0)
         assert(#freekraken.repo.branches() == 1)
         local c = freekraken.repo.commit(log[1].oid)
         assert(c.files[1].path == 'a.txt')",
    );
    assert_eq!(command(&runtime, Some(repo.path())), Ok(Reply::Done));
    // Sin repo abierto.
    assert!(command(&runtime, None).unwrap_err().contains("repo"));
}

#[test]
fn repo_write_goes_through_app_operations() {
    let dir = tempfile::tempdir().unwrap();
    let (tx, mut rx) = futures::channel::mpsc::unbounded();
    let mut s = setup(dir.path(), &["repo:write"]);
    s.events = Some(tx);
    let source = "return { commands = { go = function()
        freekraken.repo.run({ kind = 'create_branch', name = 'nueva' }) end,
        bad = function() freekraken.repo.run({ kind = 'stage', paths = {'../x'} }) end,
        rm = function() freekraken.repo.run({ kind = 'delete_everything' }) end } }";
    let runtime = Runtime::load_source(s, source).unwrap();
    let ctx = CallContext {
        repo: Some(dir.path().to_path_buf()),
    };
    assert_eq!(command(&runtime, Some(dir.path())), Ok(Reply::Done));
    let event = futures::executor::block_on(rx.next()).unwrap();
    assert_eq!(
        event,
        PluginEvent::Operation {
            plugin: "test".into(),
            repo: dir.path().to_path_buf(),
            op: RepoOp::CreateBranch {
                name: "nueva".into(),
                start: "HEAD".into(),
                checkout: false
            },
        }
    );
    for id in ["bad", "rm"] {
        let call = Call::Command {
            id: id.into(),
            target: Target::Palette,
        };
        assert!(runtime.call(&call, &ctx).is_err(), "{id}");
    }
}

#[test]
fn filesystem_and_network_follow_permissions() {
    let repo = tempfile::tempdir().unwrap();
    std::fs::write(repo.path().join("NOTES.md"), "hola").unwrap();
    let runtime = with_command(
        &["fs:NOTES.md"],
        "assert(freekraken.fs.read('NOTES.md') == 'hola')
         freekraken.fs.write('NOTES.md', 'adiós')",
    );
    assert_eq!(command(&runtime, Some(repo.path())), Ok(Reply::Done));
    assert_eq!(
        std::fs::read_to_string(repo.path().join("NOTES.md")).unwrap(),
        "adiós"
    );

    let runtime = with_command(&["fs:NOTES.md"], "freekraken.fs.read('.git/config')");
    assert!(command(&runtime, Some(repo.path())).is_err());
    let runtime = with_command(&["fs:NOTES.md"], "freekraken.fs.read('../../etc/passwd')");
    assert!(
        command(&runtime, Some(repo.path()))
            .unwrap_err()
            .contains("sale del repo")
    );

    let runtime = with_command(
        &["net:api.example.com"],
        "freekraken.http.get('https://evil.example.org/')",
    );
    assert!(
        command(&runtime, None)
            .unwrap_err()
            .contains("net:evil.example.org")
    );
}

#[test]
fn network_reaches_declared_hosts_only() {
    use std::io::{BufRead as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = std::io::BufReader::new(stream);
        let mut line = String::new();
        while reader.read_line(&mut line).unwrap() > 2 {
            line.clear();
        }
        let mut stream = reader.into_inner();
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .unwrap();
    });
    let runtime = with_command(
        &["net:127.0.0.1"],
        &format!(
            "local r = freekraken.http.get('http://127.0.0.1:{port}/x')
             assert(r.status == 200 and r.body == 'ok', r.body)"
        ),
    );
    assert_eq!(command(&runtime, None), Ok(Reply::Done));
    server.join().unwrap();
}

#[test]
fn safe_mode_blocks_network_and_programs() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = setup(dir.path(), &["net:example.com"]);
    s.policy.safe_mode = true;
    s.policy.trusted = true;
    s.policy.programs = vec!["git".into()];
    let source = "return { commands = {
        go = function() freekraken.http.get('https://example.com') end,
        run = function() freekraken.process.run('git', {'--version'}) end } }";
    let runtime = Runtime::load_source(s, source).unwrap();
    assert!(command(&runtime, None).unwrap_err().contains("modo seguro"));
    let call = Call::Command {
        id: "run".into(),
        target: Target::Palette,
    };
    let ctx = CallContext {
        repo: Some(dir.path().to_path_buf()),
    };
    assert!(
        runtime
            .call(&call, &ctx)
            .unwrap_err()
            .contains("modo seguro")
    );
}

#[test]
fn trusted_plugins_run_declared_programs() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = setup(dir.path(), &[]);
    s.policy.programs = vec!["git".into()];
    let source = "return { commands = { go = function()
        local r = freekraken.process.run('git', {'--version'})
        assert(r.code == 0 and r.stdout:find('git version')) end } }";
    let untrusted = Runtime::load_source(s.clone(), source).unwrap();
    assert!(
        command(&untrusted, Some(dir.path()))
            .unwrap_err()
            .contains("confianza")
    );
    s.policy.trusted = true;
    let trusted = Runtime::load_source(s, source).unwrap();
    assert_eq!(command(&trusted, Some(dir.path())), Ok(Reply::Done));
}

#[test]
fn translations_settings_and_json() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = setup(dir.path(), &[]);
    let mut es = BTreeMap::new();
    es.insert("hello".to_owned(), "Hola {name}".to_owned());
    s.texts = Texts::from_tables("en", BTreeMap::from([("es".to_owned(), es)]));
    s.settings.insert("limit".into(), toml::Value::Integer(5));
    let source = "return { commands = { go = function()
        assert(freekraken.t('hello', { name = 'Ana' }) == 'Hola Ana')
        assert(freekraken.t('nope') == '[nope]')
        assert(freekraken.settings.limit == 5)
        assert(freekraken.locale == 'es' and freekraken.plugin.name == 'test')
        local v = freekraken.json.decode(freekraken.json.encode({ a = 1, b = { 'x' } }))
        assert(v.a == 1 and v.b[1] == 'x') end } }";
    let runtime = Runtime::load_source(s, source).unwrap();
    assert_eq!(command(&runtime, None), Ok(Reply::Done));
}

#[test]
fn extension_points() {
    let source = r"
        return {
          hooks = {
            before_commit = function(ctx)
              if ctx.message:find('WIP') then return false, 'sin WIP' end
            end,
          },
          commit_message = function(ctx) return 'feat: ' .. #ctx.files .. ' archivos' end,
          columns = { kind = function(commits)
            local out = {}
            for _, c in ipairs(commits) do out[c.oid] = c.summary:match('^(%w+)') end
            return out
          end },
          panels = { main = {
            render = function() return { title = 'P', blocks = { { type = 'text', text = 'hola' } } } end,
            on_event = function(ev) if ev.type == 'button' then
              return { blocks = { { type = 'text', text = ev.id } } } end end,
          } },
        }";
    let runtime = load(&[], source).unwrap();
    let ctx = CallContext::default();
    let veto = |message: &str| {
        runtime
            .call(
                &Call::Hook {
                    hook: Hook::BeforeCommit,
                    data: json!({ "message": message }),
                },
                &ctx,
            )
            .unwrap()
    };
    assert_eq!(veto("WIP algo"), Reply::Veto(Some("sin WIP".into())));
    assert_eq!(veto("feat: algo"), Reply::Veto(None));
    // Un hook que el plugin no implementa no hace nada.
    let fetch = Call::Hook {
        hook: Hook::Fetch,
        data: json!({}),
    };
    assert_eq!(runtime.call(&fetch, &ctx), Ok(Reply::Done));

    let message = Call::CommitMessage {
        data: json!({ "files": ["a", "b"] }),
    };
    assert_eq!(
        runtime.call(&message, &ctx),
        Ok(Reply::Message(Some("feat: 2 archivos".into())))
    );

    let column = Call::Column {
        id: "kind".into(),
        commits: vec![crate::call::ColumnCommit {
            oid: "abc".into(),
            summary: "fix: algo".into(),
            author: "x".into(),
        }],
    };
    let Ok(Reply::Cells(cells)) = runtime.call(&column, &ctx) else {
        panic!()
    };
    assert_eq!(cells["abc"], "fix");

    let Ok(Reply::Panel(Some(panel))) =
        runtime.call(&Call::PanelRender { id: "main".into() }, &ctx)
    else {
        panic!()
    };
    assert_eq!(panel.title.as_deref(), Some("P"));
    let event = Call::PanelEvent {
        id: "main".into(),
        event: PanelEvent::Button { id: "ok".into() },
    };
    assert!(matches!(
        runtime.call(&event, &ctx),
        Ok(Reply::Panel(Some(_)))
    ));
    let event = Call::PanelEvent {
        id: "main".into(),
        event: PanelEvent::Item {
            list: "l".into(),
            item: "1".into(),
        },
    };
    assert_eq!(runtime.call(&event, &ctx), Ok(Reply::Panel(None)));
    assert_eq!(
        runtime.exported(),
        vec![
            "columns.kind",
            "commit_message",
            "hooks.before_commit",
            "panels.main.on_event",
            "panels.main.render"
        ]
    );
}

#[test]
fn ui_events() {
    let dir = tempfile::tempdir().unwrap();
    let (tx, rx) = futures::channel::mpsc::unbounded();
    let mut s = setup(dir.path(), &[]);
    s.events = Some(tx);
    let source = "return { commands = { go = function()
        freekraken.notify('hola', 'warn')
        freekraken.ui.open_panel('main')
        freekraken.ui.set_commit_message('fix: x')
        assert(not pcall(freekraken.ui.open_panel, 'otro')) end } }";
    let runtime = Runtime::load_source(s, source).unwrap();
    assert_eq!(command(&runtime, None), Ok(Reply::Done));
    drop(runtime);
    let events: Vec<_> = futures::executor::block_on(rx.collect());
    assert_eq!(events.len(), 3);
    assert!(matches!(
        &events[0],
        PluginEvent::Notify {
            level: Level::Warning,
            ..
        }
    ));
    assert!(matches!(&events[1], PluginEvent::OpenPanel { panel, .. } if panel == "main"));
}

/// Una llamada que llega mucho después de la anterior tiene su propio plazo:
/// el vencido de la anterior no la corta.
#[test]
fn a_late_call_gets_a_fresh_deadline() {
    let runtime = load(
        &[],
        "return { columns = { kind = function(commits)
           local cells = {}
           for _, c in ipairs(commits) do cells[c.oid] = string.upper(c.summary) end
           return cells
         end } }",
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(400));
    let column = Call::Column {
        id: "kind".into(),
        commits: vec![crate::call::ColumnCommit {
            oid: "abc".into(),
            summary: "fix".into(),
            author: "x".into(),
        }],
    };
    let reply = runtime.call(&column, &CallContext::default());
    assert!(matches!(reply, Ok(Reply::Cells(_))), "{reply:?}");
}
