//! Hilo de un plugin: una cola acotada de llamadas que se ejecutan en
//! orden sobre su máquina Lua. Si una llamada falla o supera un límite, el
//! hilo avisa con [`PluginEvent::Failed`] y termina.
//!
//! En modo síncrono (los tests de la interfaz), quien encola una llamada
//! espera a que el hilo la termine, y los avisos del plugin se reenvían
//! desde el hilo que llamó: ni la respuesta ni los avisos despiertan una
//! tarea desde otro hilo, algo que el planificador de test de GPUI no
//! admite. La máquina Lua sigue en su hilo porque no se puede mover entre
//! hilos.

use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures::channel::oneshot;

use crate::call::{Call, CallContext, PluginEvent, Reply};
use crate::runtime::{Runtime, Setup};

/// Llamadas pendientes como máximo; si la cola está llena, la llamada se
/// rechaza (el plugin va atrasado).
const QUEUE: usize = 32;

/// Respuesta de una llamada. Se cancela si el plugin muere antes.
pub type ReplyReceiver = oneshot::Receiver<Result<Reply, String>>;

struct Job {
    call: Call,
    ctx: CallContext,
    reply: oneshot::Sender<Result<Reply, String>>,
}

pub(crate) struct Worker {
    tx: crossbeam_channel::Sender<Job>,
    alive: Arc<AtomicBool>,
    sync: Option<SyncMode>,
}

/// Lo del modo síncrono.
struct SyncMode {
    /// El hilo terminó de cargar o de una llamada (o acabó: el canal se
    /// cierra).
    done: crossbeam_channel::Receiver<()>,
    /// Avisos del plugin, que se reenvían a `forward` desde quien llama.
    events: Mutex<UnboundedReceiver<PluginEvent>>,
    forward: Option<UnboundedSender<PluginEvent>>,
}

impl SyncMode {
    /// Espera a que el hilo termine lo que hace y reenvía sus avisos.
    fn wait(&self) {
        let _ = self.done.recv();
        let Ok(mut events) = self.events.lock() else {
            return;
        };
        while let Ok(event) = events.try_recv() {
            if let Some(forward) = &self.forward {
                let _ = forward.unbounded_send(event);
            }
        }
    }
}

impl Worker {
    /// Arranca el hilo del plugin. Con `synchronous`, carga el plugin antes
    /// de volver y cada llamada termina antes de que [`Self::send`] vuelva.
    pub(crate) fn spawn(mut setup: Setup, synchronous: bool) -> std::io::Result<Self> {
        let (tx, rx) = crossbeam_channel::bounded::<Job>(QUEUE);
        let alive = Arc::new(AtomicBool::new(true));
        let flag = alive.clone();
        let name = setup.name.clone();
        let (sync, done) = if synchronous {
            let (done_tx, done_rx) = crossbeam_channel::unbounded();
            let (events_tx, events_rx) = unbounded();
            let forward = setup.events.replace(events_tx);
            let mode = SyncMode {
                done: done_rx,
                events: Mutex::new(events_rx),
                forward,
            };
            (Some(mode), Some(done_tx))
        } else {
            (None, None)
        };
        let signal = move || {
            if let Some(done) = &done {
                let _ = done.send(());
            }
        };
        std::thread::Builder::new()
            .name(format!("plugin-{name}"))
            .spawn(move || {
                let events = setup.events.clone();
                let fail = |reason: String| {
                    flag.store(false, Ordering::SeqCst);
                    tracing::warn!(plugin = %name, %reason, "plugin desactivado");
                    if let Some(events) = &events {
                        let _ = events.unbounded_send(PluginEvent::Failed {
                            plugin: name.clone(),
                            reason,
                        });
                    }
                };
                let runtime =
                    match std::panic::catch_unwind(AssertUnwindSafe(|| Runtime::load(setup))) {
                        Ok(Ok(runtime)) => runtime,
                        Ok(Err(reason)) => return fail(reason),
                        Err(_) => return fail("pánico al cargar".to_owned()),
                    };
                signal();
                while let Ok(job) = rx.recv() {
                    let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
                        runtime.call(&job.call, &job.ctx)
                    }))
                    .unwrap_or_else(|_| Err("pánico".to_owned()));
                    let failed = result
                        .as_ref()
                        .err()
                        .map(|reason| format!("{}: {reason}", job.call.describe()));
                    let _ = job.reply.send(result);
                    if let Some(reason) = failed {
                        return fail(reason);
                    }
                    signal();
                }
            })?;
        if let Some(sync) = &sync {
            sync.wait();
        }
        Ok(Self { tx, alive, sync })
    }

    pub(crate) fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    /// Encola una llamada.
    pub(crate) fn send(&self, call: Call, ctx: CallContext) -> Result<ReplyReceiver, String> {
        if !self.is_alive() {
            return Err("el plugin no está activo".to_owned());
        }
        let (reply, rx) = oneshot::channel();
        self.tx
            .try_send(Job { call, ctx, reply })
            .map_err(|err| match err {
                crossbeam_channel::TrySendError::Full(_) => "el plugin está ocupado".to_owned(),
                crossbeam_channel::TrySendError::Disconnected(_) => {
                    "el plugin no está activo".to_owned()
                }
            })?;
        if let Some(sync) = &self.sync {
            sync.wait();
        }
        Ok(rx)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::time::Duration;

    use futures::StreamExt as _;
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::call::Target;
    use crate::permission::Policy;
    use crate::runtime::Limits;
    use crate::texts::Texts;

    fn spawn(
        source: &str,
    ) -> (
        Worker,
        futures::channel::mpsc::UnboundedReceiver<PluginEvent>,
        tempfile::TempDir,
    ) {
        spawn_with(source, false)
    }

    fn spawn_with(
        source: &str,
        synchronous: bool,
    ) -> (
        Worker,
        futures::channel::mpsc::UnboundedReceiver<PluginEvent>,
        tempfile::TempDir,
    ) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("main.lua"), source).unwrap();
        let (tx, rx) = futures::channel::mpsc::unbounded();
        let worker = Worker::spawn(
            Setup {
                name: "w".into(),
                version: "1.0.0".into(),
                dir: dir.path().to_path_buf(),
                policy: Policy::default(),
                texts: Texts::default(),
                locale: "es".into(),
                settings: BTreeMap::new(),
                panels: Vec::new(),
                limits: Limits {
                    call_timeout: Duration::from_millis(200),
                    ..Limits::default()
                },
                events: Some(tx),
            },
            synchronous,
        )
        .unwrap();
        (worker, rx, dir)
    }

    fn command(id: &str) -> Call {
        Call::Command {
            id: id.into(),
            target: Target::Palette,
        }
    }

    #[test]
    fn runs_calls_in_order_on_its_thread() {
        let (worker, _events, _dir) = spawn(
            "local n = 0
             return { commands = { inc = function() n = n + 1 end,
                                   check = function() assert(n == 2) end } }",
        );
        let a = worker.send(command("inc"), CallContext::default()).unwrap();
        let b = worker.send(command("inc"), CallContext::default()).unwrap();
        let c = worker
            .send(command("check"), CallContext::default())
            .unwrap();
        for rx in [a, b, c] {
            assert_eq!(futures::executor::block_on(rx).unwrap(), Ok(Reply::Done));
        }
        assert!(worker.is_alive());
    }

    #[test]
    fn a_failing_plugin_is_disabled_with_a_notice() {
        let (worker, mut events, _dir) = spawn(
            "return { commands = { boom = function() error('roto') end, ok = function() end } }",
        );
        let rx = worker
            .send(command("boom"), CallContext::default())
            .unwrap();
        let reply = futures::executor::block_on(rx).unwrap();
        assert!(reply.unwrap_err().contains("roto"));
        let event = futures::executor::block_on(events.next()).unwrap();
        assert!(
            matches!(event, PluginEvent::Failed { ref plugin, ref reason }
            if plugin == "w" && reason.starts_with("commands.boom") && reason.contains("roto"))
        );
        // Ya no acepta llamadas.
        assert!(!worker.is_alive());
        assert!(worker.send(command("ok"), CallContext::default()).is_err());
    }

    #[test]
    fn a_slow_plugin_is_disabled() {
        let (worker, mut events, _dir) =
            spawn("return { commands = { spin = function() while true do end end } }");
        let rx = worker
            .send(command("spin"), CallContext::default())
            .unwrap();
        assert!(futures::executor::block_on(rx).unwrap().is_err());
        let event = futures::executor::block_on(events.next()).unwrap();
        assert!(
            matches!(event, PluginEvent::Failed { ref reason, .. } if reason.contains("tiempo"))
        );
    }

    #[test]
    fn a_plugin_that_does_not_load_fails_once() {
        let (worker, mut events, _dir) = spawn("syntax error here");
        let event = futures::executor::block_on(events.next()).unwrap();
        assert!(matches!(event, PluginEvent::Failed { .. }));
        assert!(!worker.is_alive());
    }

    #[test]
    fn the_queue_is_bounded() {
        let (worker, _events, _dir) = spawn(
            "return { commands = { wait = function() local t = 0 for i = 1, 3e6 do t = t + i end end } }",
        );
        let mut pending = Vec::new();
        let mut rejected = 0;
        for _ in 0..(QUEUE * 3) {
            match worker.send(command("wait"), CallContext::default()) {
                Ok(rx) => pending.push(rx),
                Err(err) => {
                    assert!(err.contains("ocupado"));
                    rejected += 1;
                }
            }
        }
        assert!(rejected > 0);
        drop(pending);
    }

    #[test]
    fn synchronous_calls_are_done_when_send_returns() {
        let (worker, mut events, _dir) = spawn_with(
            "return { commands = {
                 hola = function() freekraken.notify('hola') end,
                 boom = function() error('roto') end } }",
            true,
        );
        let mut rx = worker
            .send(command("hola"), CallContext::default())
            .unwrap();
        // La respuesta y el aviso ya están: nada despierta a nadie después.
        assert_eq!(rx.try_recv().unwrap(), Some(Ok(Reply::Done)));
        assert!(matches!(
            events.try_recv(),
            Ok(PluginEvent::Notify { ref message, .. }) if message == "hola"
        ));
        let mut rx = worker
            .send(command("boom"), CallContext::default())
            .unwrap();
        assert!(rx.try_recv().unwrap().unwrap().is_err());
        assert!(matches!(events.try_recv(), Ok(PluginEvent::Failed { .. })));
        assert!(!worker.is_alive());

        // Un plugin que no carga avisa antes de que `spawn` vuelva.
        let (worker, mut events, _dir) = spawn_with("syntax error here", true);
        assert!(matches!(events.try_recv(), Ok(PluginEvent::Failed { .. })));
        assert!(!worker.is_alive());
    }
}
