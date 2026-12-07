//! Hilo de un plugin: una cola acotada de llamadas que se ejecutan en
//! orden sobre su máquina Lua. Si una llamada falla o supera un límite, el
//! hilo avisa con [`PluginEvent::Failed`] y termina.

use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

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
}

impl Worker {
    pub(crate) fn spawn(setup: Setup) -> std::io::Result<Self> {
        let (tx, rx) = crossbeam_channel::bounded::<Job>(QUEUE);
        let alive = Arc::new(AtomicBool::new(true));
        let flag = alive.clone();
        let name = setup.name.clone();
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
                }
            })?;
        Ok(Self { tx, alive })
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
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("main.lua"), source).unwrap();
        let (tx, rx) = futures::channel::mpsc::unbounded();
        let worker = Worker::spawn(Setup {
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
        })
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
}
