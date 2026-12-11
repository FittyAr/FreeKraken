//! Terminal integrada: un shell sobre un PTY en la carpeta del repo, con la
//! rejilla VT de `alacritty_terminal` pintada en GPUI. Se selecciona texto
//! con el ratón (doble clic: palabra; triple: línea) y se copia con
//! Ctrl+Mayús+C (⌘C en macOS).
//!
//! Ctrl+Espacio completa órdenes `git` (subórdenes, ramas, etiquetas y
//! remotos del repo) sin depender de la configuración del shell.
//!
//! Con el lector de pantalla activo, la terminal expone también el historial
//! fuera de pantalla y anuncia sola la salida nueva cuando tiene el foco (ver
//! [`a11y`]).

extern crate gpui_kit as gpui;

mod a11y;
mod colors;
mod keys;

pub use keys::{paste_bytes, to_bytes};

use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use alacritty_terminal::event::{Event as TermEvent, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::{Dimensions, Grid, Scroll};
use alacritty_terminal::index::{Column, Line, Point as GridPoint, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::tty;
use freekraken_complete::git::{self as git_complete, GitWords};
use freekraken_i18n::{t, t_with};
use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use gpui::component::ActiveTheme as _;
use gpui::component::live_region::LiveRegion;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, ClipboardItem, Context, EventEmitter, FocusHandle, Focusable, FontStyle, FontWeight,
    HighlightStyle, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, Render,
    ScrollDelta, ScrollEvent, StatefulInteractiveElement as _, StrikethroughStyle, Styled as _,
    StyledText, Task, UnderlineStyle, WeakEntity, Window, canvas, div, font, point, px,
};

/// Contexto de teclado de la terminal.
pub const CONTEXT: &str = "Terminal";

/// Lo que la terminal avisa.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalEvent {
    TitleChanged(String),
    /// Terminó el programa de `command` y la terminal siguió con el shell.
    CommandExited,
    /// El shell terminó.
    Exited,
}

/// Opciones para lanzar el shell.
#[derive(Debug, Clone, PartialEq)]
pub struct TerminalOptions {
    pub cwd: PathBuf,
    /// Programa del shell; sin valor, el del sistema.
    pub shell: Option<String>,
    pub font_size: f32,
    /// Alto de cada línea respecto al tamaño de letra.
    pub line_height: f32,
    pub scrollback: usize,
    /// Anunciar al lector de pantalla la salida nueva.
    pub announce_output: bool,
    /// Programa y argumentos que se lanzan en lugar del shell (un agente de
    /// código). La terminal termina cuando termina el programa, salvo con
    /// [`Self::shell_after_command`].
    pub command: Option<Vec<String>>,
    /// Familia de la fuente; sin valor, la monoespaciada del tema.
    pub font_family: Option<String>,
    pub cursor: CursorShape,
    /// Al terminar `command`, abrir el shell en la misma terminal, con la
    /// salida del programa todavía a la vista.
    pub shell_after_command: bool,
}

/// Forma del cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CursorShape {
    #[default]
    Block,
    Bar,
    Underline,
}

/// De dónde salen las ramas, etiquetas y remotos para completar.
pub type WordsSource = Rc<dyn Fn(&App) -> GitWords>;

/// Puente de los eventos del hilo del PTY al hilo de la interfaz.
#[derive(Clone)]
struct Listener(UnboundedSender<TermEvent>);

impl EventListener for Listener {
    fn send_event(&self, event: TermEvent) {
        let _ = self.0.unbounded_send(event);
    }
}

/// Tamaño de la rejilla.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GridSize {
    columns: usize,
    lines: usize,
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.lines
    }
    fn screen_lines(&self) -> usize {
        self.lines
    }
    fn columns(&self) -> usize {
        self.columns
    }
}

/// El shell en marcha.
struct Session {
    term: Arc<FairMutex<Term<Listener>>>,
    sender: EventLoopSender,
    /// Proceso lanzado en el PTY (el shell o el programa de `command`).
    pid: Option<u32>,
    events: Task<()>,
}

impl Drop for Session {
    /// Al cerrar la terminal se para el hilo del PTY y con él el shell.
    fn drop(&mut self) {
        let _ = self.sender.send(Msg::Shutdown);
    }
}

/// Una terminal con su shell.
pub struct TerminalView {
    session: Option<Session>,
    /// No se pudo lanzar el shell.
    error: Option<String>,
    size: GridSize,
    font_size: f32,
    /// Alto de cada línea respecto al tamaño de letra.
    line_ratio: f32,
    title: String,
    /// Opciones con las que se lanzó (para abrir el shell tras `command`).
    options: TerminalOptions,
    exit: ExitState,
    /// Tareas de eventos de sesiones anteriores: la rejilla se conserva al
    /// abrir el shell y sigue avisando por el canal de la primera.
    retired: Vec<Task<()>>,
    focus: FocusHandle,
    /// Esquina superior izquierda de la rejilla en la ventana.
    origin: Point<Pixels>,
    /// Ancho de una celda medido al pintar.
    cell_width: f32,
    /// Se está arrastrando una selección.
    selecting: bool,
    speech: Speech,
    font_family: Option<String>,
    cursor_shape: CursorShape,
    words: Option<WordsSource>,
    /// Candidatos de la última vez que se completó, mientras no se teclee
    /// otra cosa.
    completions: Vec<String>,
}

/// Estado de salida del programa y del shell.
#[derive(Debug, Default, Clone, Copy)]
struct ExitState {
    /// Ya no queda proceso en la terminal.
    exited: bool,
    /// Terminó el programa de `command` (y, si se pidió, siguió el shell).
    command_finished: bool,
    /// El fin del programa llegó por `ChildExit`: el `Exit` que lo sigue
    /// no es del shell nuevo.
    swallow_exit: bool,
}

/// Lo del lector de pantalla: anuncios de la salida nueva (ver
/// [`a11y::Announcer`]).
#[derive(Default)]
struct Speech {
    enabled: bool,
    announcer: a11y::Announcer,
    task: Option<Task<()>>,
    /// Último anuncio con su número: cada uno es un nodo nuevo, para que se
    /// lea aunque repita el texto.
    announcement: Option<(usize, String)>,
    /// Estado de la ventana en el último pintado.
    a11y_active: bool,
    focused: bool,
}

impl EventEmitter<TerminalEvent> for TerminalView {}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Programa y argumentos que se lanzan en el PTY; `None` es el shell por
/// defecto del sistema. En una carpeta de WSL (`wsl`), el shell es el de la
/// distribución, ya en la carpeta: el shell configurado es de Windows y no
/// sabría trabajar en ella. El programa de `command` (un agente) se lanza
/// tal cual; en WSL, dentro de la distribución y con el `PATH` de su shell.
fn program_for(
    options: &TerminalOptions,
    wsl: Option<&freekraken_git::wsl::WslPath>,
) -> Option<(String, Vec<String>)> {
    if let Some(command) = options.command.as_ref().filter(|c| !c.is_empty()) {
        return Some(match wsl {
            Some(wsl) => (
                "wsl.exe".to_owned(),
                freekraken_git::wsl::command_args(wsl, command),
            ),
            None => (command[0].clone(), command[1..].to_vec()),
        });
    }
    if let Some(wsl) = wsl {
        return Some(("wsl.exe".to_owned(), freekraken_git::wsl::shell_args(wsl)));
    }
    let mut words = options
        .shell
        .as_deref()?
        .split_whitespace()
        .map(str::to_owned);
    words.next().map(|program| (program, words.collect()))
}

/// Título que la consola de Windows pone al arrancar un programa: la ruta
/// absoluta de su ejecutable (`C:\WINDOWS\System32\cmd.exe`).
fn is_console_default_title(title: &str) -> bool {
    let title = title.trim();
    let bytes = title.as_bytes();
    let absolute = title.starts_with(r"\\")
        || (bytes.len() > 2 && bytes[0].is_ascii_alphabetic() && &bytes[1..3] == br":\");
    absolute
        && std::path::Path::new(title)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
}

/// Argumentos que se añaden a un shell `cmd` sin `/K` ni `/C` para que
/// entre en `dir` si es una carpeta de red (ver
/// [`freekraken_git::cmd_network_dir`]).
fn cmd_in_network_dir(program: &str, args: &[String], dir: &Path) -> Option<[String; 3]> {
    let has_command = args
        .iter()
        .any(|a| a.eq_ignore_ascii_case("/k") || a.eq_ignore_ascii_case("/c"));
    let [pushd, dir] = freekraken_git::cmd_network_dir(Path::new(program), dir)?;
    (!has_command).then(|| ["/K".to_owned(), pushd, dir])
}

/// Shell por defecto del sistema.
fn default_shell() -> Option<(String, Vec<String>)> {
    if cfg!(windows) {
        let program = ["pwsh.exe", "powershell.exe"]
            .into_iter()
            .find(|p| which_exists(p))
            .unwrap_or("cmd.exe");
        return Some((program.to_owned(), Vec::new()));
    }
    // En Unix, `None` usa `$SHELL` o el del usuario.
    None
}

fn which_exists(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(program).is_file()))
}

/// Una línea de la terminal: texto y estilos por rango de bytes.
type Row = (String, Vec<(Range<usize>, HighlightStyle)>);

impl TerminalView {
    /// Lanza el shell. Si no se pudo crear el PTY, la vista lo muestra y
    /// [`Self::error`] lo devuelve.
    pub fn new(options: &TerminalOptions, cx: &mut Context<Self>) -> Self {
        let size = GridSize {
            columns: 100,
            lines: 24,
        };
        let (session, error) = match Self::spawn(options, size, cx) {
            Ok(session) => (Some(session), None),
            Err(err) => (None, Some(err.to_string())),
        };
        Self {
            exit: ExitState {
                exited: session.is_none(),
                ..ExitState::default()
            },
            session,
            error,
            size,
            font_size: options.font_size,
            line_ratio: options.line_height,
            title: String::new(),
            options: options.clone(),
            retired: Vec::new(),
            focus: cx.focus_handle(),
            origin: Point::default(),
            cell_width: options.font_size * 0.6,
            selecting: false,
            speech: Speech {
                enabled: options.announce_output,
                ..Speech::default()
            },
            font_family: family(options),
            cursor_shape: options.cursor,
            words: None,
            completions: Vec::new(),
        }
    }

    /// Terminal sin shell (tests de la interfaz): se dibuja vacía.
    pub fn without_shell(options: &TerminalOptions, cx: &mut Context<Self>) -> Self {
        Self {
            session: None,
            error: None,
            size: GridSize {
                columns: 100,
                lines: 24,
            },
            font_size: options.font_size,
            line_ratio: options.line_height,
            title: String::new(),
            exit: ExitState::default(),
            options: options.clone(),
            retired: Vec::new(),
            focus: cx.focus_handle(),
            origin: Point::default(),
            cell_width: options.font_size * 0.6,
            selecting: false,
            speech: Speech {
                enabled: options.announce_output,
                ..Speech::default()
            },
            font_family: family(options),
            cursor_shape: options.cursor,
            words: None,
            completions: Vec::new(),
        }
    }

    fn spawn(
        options: &TerminalOptions,
        size: GridSize,
        cx: &mut Context<Self>,
    ) -> std::io::Result<Session> {
        let (events_tx, events_rx) = unbounded();
        let listener = Listener(events_tx);
        let config = Config {
            scrolling_history: options.scrollback,
            ..Config::default()
        };
        let term = Arc::new(FairMutex::new(Term::new(config, &size, listener.clone())));
        Self::spawn_in(term, listener, events_rx, options, size, cx)
    }

    /// Lanza el programa (o el shell) de `options` sobre la rejilla `term`.
    fn spawn_in(
        term: Arc<FairMutex<Term<Listener>>>,
        listener: Listener,
        mut events_rx: futures::channel::mpsc::UnboundedReceiver<TermEvent>,
        options: &TerminalOptions,
        size: GridSize,
        cx: &mut Context<Self>,
    ) -> std::io::Result<Session> {
        let wsl = freekraken_git::wsl::on_host(&options.cwd);
        let mut working_directory = Some(options.cwd.clone());
        let shell = program_for(options, wsl.as_ref())
            .or_else(default_shell)
            .map(|(program, mut args)| {
                // `cmd` no arranca en una carpeta de red: entra con `pushd`.
                if options.command.is_none()
                    && let Some(pushd) = cmd_in_network_dir(&program, &args, &options.cwd)
                {
                    args.extend(pushd);
                    working_directory = None;
                }
                tty::Shell::new(program, args)
            });
        let pty_options = tty::Options {
            shell,
            working_directory,
            drain_on_exit: false,
            env: HashMap::from([
                ("TERM".to_owned(), "xterm-256color".to_owned()),
                ("COLORTERM".to_owned(), "truecolor".to_owned()),
                ("TERM_PROGRAM".to_owned(), "FreeKraken".to_owned()),
            ]),
            #[cfg(windows)]
            escape_args: true,
        };
        let pty = tty::new(
            &pty_options,
            window_size(size, options.font_size, options.line_height),
            0,
        )?;
        #[cfg(unix)]
        let pid = Some(pty.child().id());
        #[cfg(windows)]
        let pid = pty.child_watcher().pid().map(std::num::NonZeroU32::get);
        #[cfg(not(any(unix, windows)))]
        let pid = None;
        let event_loop = EventLoop::new(term.clone(), listener, pty, false, false)?;
        let sender = event_loop.channel();
        event_loop.spawn();

        let events = cx.spawn(async move |this: WeakEntity<Self>, cx| {
            while let Some(event) = events_rx.next().await {
                let alive = this.update(cx, |this, cx| this.on_term_event(event, cx));
                if alive.is_err() {
                    break;
                }
            }
        });
        Ok(Session {
            term,
            sender,
            pid,
            events,
        })
    }

    /// Aplica a una terminal abierta lo que no depende del programa: letra,
    /// interlineado, cursor, historial y lector de pantalla.
    pub fn restyle(&mut self, options: &TerminalOptions, cx: &mut Context<Self>) {
        self.font_size = options.font_size;
        self.line_ratio = options.line_height;
        self.font_family = family(options);
        self.cursor_shape = options.cursor;
        self.speech.enabled = options.announce_output;
        if options.scrollback != self.options.scrollback
            && let Some(session) = &self.session
        {
            session.term.lock().set_options(Config {
                scrolling_history: options.scrollback,
                ..Config::default()
            });
        }
        // Los mismos valores valen para el shell que sigue a un programa.
        self.options = TerminalOptions {
            cwd: self.options.cwd.clone(),
            shell: self.options.shell.clone(),
            command: self.options.command.clone(),
            shell_after_command: self.options.shell_after_command,
            ..options.clone()
        };
        cx.notify();
    }

    /// Ramas, etiquetas y remotos que ofrece Ctrl+Espacio tras `git`.
    pub fn set_words_source(&mut self, source: WordsSource) {
        self.words = Some(source);
    }

    /// Candidatos que se muestran tras completar.
    pub fn completions(&self) -> &[String] {
        &self.completions
    }

    /// Completa la orden `git` de la línea del cursor: escribe lo común a
    /// los candidatos y, si hay varios, los muestra.
    pub fn complete_git(&mut self, cx: &mut Context<Self>) {
        let line = self
            .with_term(|t| {
                let cursor = t.grid().cursor.point;
                line_before(t.grid(), cursor)
            })
            .unwrap_or_default();
        let words = self.words.as_ref().map_or_default(|f| f(cx));
        match git_complete::complete(&line, &words) {
            Some(done) => {
                if !done.insert.is_empty() {
                    self.write(done.insert.into_bytes());
                }
                self.completions = if done.candidates.len() > 1 {
                    done.candidates
                } else {
                    Vec::new()
                };
            }
            None => self.completions.clear(),
        }
        cx.notify();
    }

    /// Fila y columna de la barra del cursor, si se pinta como barra.
    fn cursor_bar(&self, focused: bool) -> Option<(usize, usize)> {
        if !focused || self.cursor_shape != CursorShape::Bar {
            return None;
        }
        let (line, column) = self
            .with_term(|t| {
                let content = t.renderable_content();
                let point = content.cursor.point;
                (content.mode.contains(TermMode::SHOW_CURSOR) && content.display_offset == 0)
                    .then_some((point.line.0, point.column.0))
            })
            .flatten()?;
        Some((usize::try_from(line).ok()?, column))
    }

    /// Terminó el programa de `command`: si se pidió, sigue el shell en la
    /// misma rejilla. Devuelve si lo abrió.
    fn continue_with_shell(&mut self, child_exit: bool, cx: &mut Context<Self>) -> bool {
        if self.options.command.is_none() || self.exit.command_finished {
            return false;
        }
        self.exit.command_finished = true;
        cx.emit(TerminalEvent::CommandExited);
        if !self.options.shell_after_command {
            return false;
        }
        let Some(mut old) = self.session.take() else {
            return false;
        };
        // El programa pudo dejar la pantalla alternativa, el cursor oculto o
        // colores puestos: se restablecen y se avisa en la propia terminal.
        let notice = format!(
            "\x1b[?1049l\x1b[?25h\x1b[0m\r\n\x1b[2m{}\x1b[0m\r\n",
            t("terminal.command_finished")
        );
        {
            let mut term = old.term.lock();
            let mut parser: alacritty_terminal::vte::ansi::Processor =
                alacritty_terminal::vte::ansi::Processor::new();
            parser.advance(&mut *term, notice.as_bytes());
        }
        let (events_tx, events_rx) = unbounded();
        let shell_options = TerminalOptions {
            command: None,
            ..self.options.clone()
        };
        let term = old.term.clone();
        self.retired
            .push(std::mem::replace(&mut old.events, Task::ready(())));
        drop(old);
        match Self::spawn_in(
            term,
            Listener(events_tx),
            events_rx,
            &shell_options,
            self.size,
            cx,
        ) {
            Ok(session) => {
                self.exit.swallow_exit = child_exit;
                self.session = Some(session);
                cx.notify();
                true
            }
            Err(err) => {
                self.error = Some(err.to_string());
                false
            }
        }
    }

    /// El programa de `command` terminó (aunque la terminal siga con el
    /// shell).
    pub fn command_finished(&self) -> bool {
        self.exit.command_finished
    }

    /// Proceso del PTY: el shell (o el programa de `command`, mientras
    /// dure). Sirve para buscar agentes lanzados a mano en el shell.
    pub fn process_id(&self) -> Option<u32> {
        self.session.as_ref().and_then(|s| s.pid)
    }

    /// Por qué no arrancó el shell.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn has_exited(&self) -> bool {
        self.exit.exited
    }

    /// Escribe bytes en el shell, como si se teclearan.
    pub fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        if let Some(session) = &self.session {
            let _ = session.sender.send(Msg::Input(bytes.into()));
        }
    }

    fn with_term<R>(&self, f: impl FnOnce(&mut Term<Listener>) -> R) -> Option<R> {
        self.session.as_ref().map(|s| f(&mut s.term.lock()))
    }

    /// Pega texto (respetando el modo de pegado entre corchetes).
    pub fn paste(&self, text: &str) {
        let bracketed = self
            .with_term(|t| t.mode().contains(TermMode::BRACKETED_PASTE))
            .unwrap_or(false);
        self.write(paste_bytes(text, bracketed));
    }

    fn on_term_event(&mut self, event: TermEvent, cx: &mut Context<Self>) {
        match event {
            TermEvent::Wakeup => {
                if self.speech.enabled && self.speech.a11y_active {
                    self.speech.announcer.output(Instant::now());
                    self.schedule_announcement(cx);
                }
                cx.notify();
            }
            TermEvent::MouseCursorDirty | TermEvent::CursorBlinkingChange => {
                cx.notify();
            }
            TermEvent::Title(title) => {
                // La consola de Windows titula la ventana con la ruta del
                // programa (`C:\WINDOWS\System32\wsl.exe`) hasta que el
                // shell pone el suyo: no dice nada y se deja el de la app.
                let title = if cfg!(windows) && is_console_default_title(&title) {
                    String::new()
                } else {
                    title
                };
                self.title.clone_from(&title);
                cx.emit(TerminalEvent::TitleChanged(title));
            }
            TermEvent::ResetTitle => {
                self.title.clear();
                cx.emit(TerminalEvent::TitleChanged(String::new()));
            }
            TermEvent::PtyWrite(text) => self.write(text.into_bytes()),
            TermEvent::ClipboardStore(_, text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            TermEvent::ClipboardLoad(_, format) => {
                let text = cx
                    .read_from_clipboard()
                    .and_then(|item| item.text())
                    .unwrap_or_default();
                self.write(format(&text).into_bytes());
            }
            TermEvent::ColorRequest(..) | TermEvent::Bell => {}
            TermEvent::TextAreaSizeRequest(format) => {
                let size = window_size(self.size, self.font_size, self.line_ratio);
                self.write(format(size).into_bytes());
            }
            TermEvent::Exit if std::mem::take(&mut self.exit.swallow_exit) => {}
            TermEvent::Exit | TermEvent::ChildExit(_) => {
                let child_exit = matches!(event, TermEvent::ChildExit(_));
                if self.continue_with_shell(child_exit, cx) {
                    return;
                }
                if !self.exit.exited {
                    self.exit.exited = true;
                    cx.emit(TerminalEvent::Exited);
                }
                cx.notify();
            }
        }
    }

    /// Programa el siguiente vistazo a la salida, si no hay uno ya.
    fn schedule_announcement(&mut self, cx: &mut Context<Self>) {
        if self.speech.task.is_some() {
            return;
        }
        let Some(wait) = self.speech.announcer.wait(Instant::now()) else {
            return;
        };
        self.speech.task = Some(cx.spawn(async move |this: WeakEntity<Self>, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| {
                this.speech.task = None;
                this.check_output(cx);
            });
        }));
    }

    /// Mira la salida y, si toca, la anuncia.
    fn check_output(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        if self
            .speech
            .announcer
            .wait(now)
            .is_some_and(|wait| !wait.is_zero())
        {
            self.schedule_announcement(cx);
            return;
        }
        let snapshot = self.with_term(|t| output_snapshot(t)).flatten();
        let Some((lines, input)) = snapshot else {
            self.speech.announcer.reset();
            return;
        };
        if let Some(said) = self.speech.announcer.take(now, lines, &input)
            && self.speech.focused
        {
            let n = self.speech.announcement.as_ref().map_or(0, |(n, _)| n + 1);
            self.speech.announcement = Some((n, announcement_text(&said)));
            cx.notify();
        }
    }

    /// Líneas del historial por encima de lo visible, para el lector.
    fn history_rows(&self) -> Vec<String> {
        self.with_term(|t| history_above(t.grid(), a11y::HISTORY_LINES))
            .unwrap_or_default()
    }

    /// Líneas para el lector: el historial (si está activo) y las visibles.
    fn a11y_lines(
        &mut self,
        rows: &[Row],
        cursor: Option<(usize, usize)>,
        focused: bool,
        window: &Window,
    ) -> (Vec<a11y::Line>, Option<(usize, usize)>) {
        let a11y_active = window.is_a11y_active();
        if a11y_active != self.speech.a11y_active {
            // Al activarse el lector, lo que ya había no es nuevo.
            self.speech.announcer.reset();
        }
        self.speech.a11y_active = a11y_active;
        self.speech.focused = focused;
        // El historial solo se prepara si alguien lo va a leer.
        let history = if a11y_active {
            self.history_rows()
        } else {
            Vec::new()
        };
        let texts: Vec<&str> = history
            .iter()
            .map(String::as_str)
            .chain(rows.iter().map(|(text, _)| text.as_str()))
            .collect();
        let cursor = cursor.map(|(row, column)| (row + history.len(), column));
        a11y::lines(&texts, cursor)
    }

    fn set_size(&mut self, size: GridSize, cx: &mut Context<Self>) {
        if size == self.size || size.columns < 2 || size.lines < 1 {
            return;
        }
        self.size = size;
        if let Some(session) = &self.session {
            session.term.lock().resize(size);
            let _ = session.sender.send(Msg::Resize(window_size(
                size,
                self.font_size,
                self.line_ratio,
            )));
        }
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let m = &keystroke.modifiers;
        // Copiar y pegar con Ctrl+Mayús (⌘ en macOS).
        let shortcut = m.control && m.shift || m.platform;
        if shortcut && keystroke.key == "c" {
            self.copy_selection(cx);
            cx.stop_propagation();
            return;
        }
        if m.control && !m.shift && !m.alt && keystroke.key == "space" {
            self.complete_git(cx);
            cx.stop_propagation();
            return;
        }
        if !self.completions.is_empty() {
            self.completions.clear();
            cx.notify();
        }
        let paste = shortcut && keystroke.key == "v";
        if paste {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                self.paste(&text);
            }
            cx.stop_propagation();
            return;
        }
        if m.shift && matches!(keystroke.key.as_str(), "pageup" | "pagedown") {
            let lines = i32::try_from(self.size.lines).unwrap_or(24);
            let delta = if keystroke.key == "pageup" {
                lines
            } else {
                -lines
            };
            self.with_term(|t| t.scroll_display(Scroll::Delta(delta)));
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let app_cursor = self
            .with_term(|t| t.mode().contains(TermMode::APP_CURSOR))
            .unwrap_or(false);
        if let Some(bytes) = to_bytes(keystroke, app_cursor) {
            // Al teclear se vuelve al final del historial y se quita la
            // selección.
            self.with_term(|t| {
                t.scroll_display(Scroll::Bottom);
                t.selection = None;
            });
            self.write(bytes);
            cx.stop_propagation();
        }
    }

    /// Texto seleccionado.
    pub fn selected_text(&self) -> Option<String> {
        self.with_term(|t| t.selection_to_string())
            .flatten()
            .filter(|text| !text.is_empty())
    }

    /// Copia la selección al portapapeles. Devuelve si había algo que copiar.
    pub fn copy_selection(&self, cx: &mut App) -> bool {
        match self.selected_text() {
            Some(text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                true
            }
            None => false,
        }
    }

    /// Celda bajo una posición de la ventana.
    fn cell_at(&self, position: Point<Pixels>) -> (GridPoint, Side) {
        let offset = self.with_term(|t| t.grid().display_offset()).unwrap_or(0);
        grid_point(
            position - self.origin,
            (
                self.cell_width,
                line_height(self.font_size, self.line_ratio),
            ),
            self.size,
            offset,
        )
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        let (cell, side) = self.cell_at(event.position);
        let kind = selection_kind(event.click_count);
        self.with_term(|t| t.selection = Some(Selection::new(kind, cell, side)));
        self.selecting = true;
        cx.notify();
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selecting || event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let (cell, side) = self.cell_at(event.position);
        self.with_term(|t| {
            if let Some(selection) = t.selection.as_mut() {
                selection.update(cell, side);
            }
        });
        cx.notify();
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.selecting = false;
    }

    fn on_scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let line_height = line_height(self.font_size, self.line_ratio);
        let lines = match event.delta {
            ScrollDelta::Lines(delta) => delta.y.round(),
            ScrollDelta::Pixels(delta) => (f32::from(delta.y) / line_height).round(),
        };
        #[allow(
            clippy::cast_possible_truncation,
            reason = "unas pocas líneas por evento"
        )]
        let lines = lines as i32;
        if lines != 0 {
            self.with_term(|t| t.scroll_display(Scroll::Delta(lines)));
            cx.notify();
        }
    }

    /// Líneas visibles con su texto y estilos.
    /// Filas visibles con su estilo y, si se ve, el cursor como
    /// `(fila, carácter)` para el lector de pantalla.
    fn rows(&self, focused: bool, base: colors::Base) -> (Vec<Row>, Option<(usize, usize)>) {
        let Some(session) = &self.session else {
            return (Vec::new(), None);
        };
        let shape = self.cursor_shape;
        let term = session.term.lock();
        let content = term.renderable_content();
        let offset = i32::try_from(content.display_offset).unwrap_or(0);
        let show_cursor = content.mode.contains(TermMode::SHOW_CURSOR) && offset == 0;
        let cursor = content.cursor.point;
        let selection = content.selection;
        let mut rows: Vec<Row> = vec![(String::new(), Vec::new()); self.size.lines];
        let mut cursor_cell = None;
        for indexed in content.display_iter {
            let cell = &indexed.cell;
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            let Ok(row) = usize::try_from(indexed.point.line.0 + offset) else {
                continue;
            };
            let Some((text, styles)) = rows.get_mut(row) else {
                continue;
            };
            let mut fg = colors::resolve(cell.fg, content.colors, base);
            let mut bg = colors::resolve(cell.bg, content.colors, base);
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if cell.flags.contains(Flags::DIM) {
                fg = fg.opacity(0.7);
            }
            if cell.flags.contains(Flags::HIDDEN) {
                fg = bg;
            }
            if selection.is_some_and(|s| s.contains(indexed.point)) {
                bg = base.selection;
            }
            let is_cursor = show_cursor && indexed.point == cursor;
            if is_cursor {
                cursor_cell = Some((row, text.chars().count()));
            }
            // Bloque: se invierte la celda. Barra: el borde izquierdo se
            // pinta aparte (ver `render`). Subrayado: una raya gruesa.
            let block = is_cursor && focused && shape == CursorShape::Block;
            if block {
                std::mem::swap(&mut fg, &mut bg);
                bg = base.cursor;
            }
            let cursor_line = is_cursor && (!focused || shape == CursorShape::Underline);
            let style = HighlightStyle {
                color: Some(fg),
                background_color: (bg != base.background || block).then_some(bg),
                font_weight: cell.flags.contains(Flags::BOLD).then_some(FontWeight::BOLD),
                font_style: cell
                    .flags
                    .contains(Flags::ITALIC)
                    .then_some(FontStyle::Italic),
                underline: (cell.flags.intersects(Flags::ALL_UNDERLINES) || cursor_line).then(
                    || UnderlineStyle {
                        thickness: px(if cursor_line && focused { 2. } else { 1. }),
                        color: Some(if cursor_line && focused {
                            base.cursor
                        } else {
                            fg
                        }),
                        wavy: cell.flags.contains(Flags::UNDERCURL) && !cursor_line,
                    },
                ),
                strikethrough: cell
                    .flags
                    .contains(Flags::STRIKEOUT)
                    .then(|| StrikethroughStyle {
                        thickness: px(1.),
                        color: Some(fg),
                    }),
                ..HighlightStyle::default()
            };
            let start = text.len();
            text.push(if cell.c == '\0' || cell.c == '\t' {
                ' '
            } else {
                cell.c
            });
            if let Some(extra) = cell.zerowidth() {
                text.extend(extra.iter());
            }
            let end = text.len();
            match styles.last_mut() {
                Some((range, last)) if *last == style && range.end == start => range.end = end,
                _ => styles.push((start..end, style)),
            }
        }
        (rows, cursor_cell)
    }
}

/// Texto de la línea de `point` hasta su columna, sin quitar los espacios
/// del final (cuentan para saber si se empieza una palabra nueva).
fn line_before(grid: &Grid<Cell>, point: GridPoint) -> String {
    let row = &grid[point.line];
    let mut text = String::new();
    for column in 0..point.column.0.min(grid.columns()) {
        let cell = &row[Column(column)];
        if cell
            .flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        {
            continue;
        }
        text.push(if cell.c == '\0' || cell.c == '\t' {
            ' '
        } else {
            cell.c
        });
    }
    text
}

/// Texto de una línea de la rejilla, sin el relleno del final.
fn line_text(grid: &Grid<Cell>, line: Line) -> String {
    let row = &grid[line];
    let mut text = String::with_capacity(grid.columns());
    for column in 0..grid.columns() {
        let cell = &row[Column(column)];
        if cell
            .flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        {
            continue;
        }
        text.push(if cell.c == '\0' || cell.c == '\t' {
            ' '
        } else {
            cell.c
        });
        if let Some(extra) = cell.zerowidth() {
            text.extend(extra.iter());
        }
    }
    text.truncate(text.trim_end().len());
    text
}

/// Líneas terminadas (por encima del cursor, con parte del historial) y la
/// del cursor, para ver qué salida es nueva. `None` con un programa a
/// pantalla completa (editores, paginadores): la redibujan entera, así que
/// no se anuncia; se lee navegando.
fn output_snapshot<T>(term: &Term<T>) -> Option<(Vec<String>, String)> {
    if term.mode().contains(TermMode::ALT_SCREEN) {
        return None;
    }
    let grid = term.grid();
    let cursor = grid.cursor.point.line;
    let history = i32::try_from(grid.history_size().min(a11y::HISTORY_LINES)).unwrap_or_default();
    let lines = (-history..cursor.0)
        .map(|line| line_text(grid, Line(line)))
        .collect();
    Some((lines, line_text(grid, cursor)))
}

/// Hasta `max` líneas del historial justo por encima de lo que se ve.
fn history_above(grid: &Grid<Cell>, max: usize) -> Vec<String> {
    let offset = grid.display_offset();
    let above = grid.history_size().saturating_sub(offset).min(max);
    let top = -i32::try_from(offset).unwrap_or_default();
    let first = top - i32::try_from(above).unwrap_or_default();
    (first..top)
        .map(|line| line_text(grid, Line(line)))
        .collect()
}

/// Lo que se lee de la salida nueva: las líneas y, si hay más, cuántas.
fn announcement_text(said: &a11y::Announcement) -> String {
    let lines = said.lines.join("\n");
    if said.total > said.lines.len() {
        t_with(
            "terminal.output_many",
            &[("count", &said.total.to_string()), ("lines", &lines)],
        )
    } else {
        lines
    }
}

/// Familia elegida, si no está en blanco.
fn family(options: &TerminalOptions) -> Option<String> {
    options.font_family.clone().filter(|f| !f.trim().is_empty())
}

fn line_height(font_size: f32, ratio: f32) -> f32 {
    (font_size * ratio).round()
}

/// Un clic selecciona letras; dos, palabras; tres, líneas.
fn selection_kind(click_count: usize) -> SelectionType {
    match click_count {
        0 | 1 => SelectionType::Simple,
        2 => SelectionType::Semantic,
        _ => SelectionType::Lines,
    }
}

/// Celda y mitad de la celda en una posición relativa a la rejilla, teniendo
/// en cuenta cuánto se ha desplazado hacia el historial.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "posiciones dentro de una rejilla pequeña"
)]
fn grid_point(
    position: Point<Pixels>,
    (cell_width, line_height): (f32, f32),
    size: GridSize,
    display_offset: usize,
) -> (GridPoint, Side) {
    let x = f32::from(position.x).max(0.0) / cell_width.max(1.0);
    let y = f32::from(position.y).max(0.0) / line_height.max(1.0);
    let column = (x.floor() as usize).min(size.columns.saturating_sub(1));
    let line = (y.floor() as usize).min(size.lines.saturating_sub(1));
    // Pasado el final de la línea cuenta como la mitad derecha de la última.
    let past_end = x.floor() as usize > column;
    let half = if past_end || x.fract() >= 0.5 {
        Side::Right
    } else {
        Side::Left
    };
    let point = GridPoint::new(Line(line as i32 - display_offset as i32), Column(column));
    (point, half)
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "medidas de celda pequeñas y positivas"
)]
fn window_size(size: GridSize, font_size: f32, ratio: f32) -> WindowSize {
    WindowSize {
        num_lines: u16::try_from(size.lines).unwrap_or(u16::MAX),
        num_cols: u16::try_from(size.columns).unwrap_or(u16::MAX),
        cell_width: (font_size * 0.6).round() as u16,
        cell_height: line_height(font_size, ratio) as u16,
    }
}

impl Render for TerminalView {
    #[allow(
        clippy::too_many_lines,
        reason = "la rejilla, sus capas y los eventos se montan juntos"
    )]
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let family: gpui::SharedString = self
            .font_family
            .clone()
            .map_or_else(|| theme.mono_font_family.clone(), Into::into);
        let font_size = px(self.font_size);
        let font_id = window.text_system().resolve_font(&font(family.clone()));
        let cell_width = window
            .text_system()
            .advance(font_id, font_size, 'm')
            .map_or(self.font_size * 0.6, |s| f32::from(s.width));
        let line_height = line_height(self.font_size, self.line_ratio);
        let focused = self.focus.is_focused(window);
        let base = colors::Base {
            foreground: theme.foreground,
            background: theme.background,
            cursor: theme.primary,
            selection: theme.selection,
            dark: theme.is_dark(),
        };
        let (rows, cursor) = self.rows(focused, base);
        let bar = self.cursor_bar(focused);
        let completions = self.completions.join("  ");
        let (a11y_lines, a11y_cursor) = self.a11y_lines(&rows, cursor, focused, window);
        let announcement = self.speech.announcement.clone().filter(|_| focused);
        let view = cx.entity().downgrade();
        let padding = 6.0;
        // Mide el espacio disponible y ajusta la rejilla a él.
        let measure = canvas(
            move |bounds, _, cx| {
                let width = f32::from(bounds.size.width) - padding * 2.0;
                let height = f32::from(bounds.size.height) - padding * 2.0;
                #[allow(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "cociente positivo y acotado"
                )]
                let size = GridSize {
                    columns: (width / cell_width).floor().max(2.0) as usize,
                    lines: (height / line_height).floor().max(1.0) as usize,
                };
                let origin = bounds.origin + point(px(padding), px(padding));
                let _ = view.update(cx, |this, cx| {
                    this.origin = origin;
                    this.cell_width = cell_width;
                    this.set_size(size, cx);
                });
            },
            |_, (), _, _| {},
        )
        .absolute()
        .size_full();
        let exited = self.exit.exited;
        let error = self.error.clone();
        div()
            .id("terminal")
            .role(gpui::Role::Terminal)
            .aria_label(if self.title.is_empty() {
                t("terminal.label")
            } else {
                t_with("terminal.label_titled", &[("title", &self.title)])
            })
            .a11y_synthetic_children(move |builder| {
                a11y::build(builder, &a11y_lines, a11y_cursor);
            })
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_scroll(cx.listener(Self::on_scroll))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .cursor_text()
            .relative()
            .size_full()
            .p(px(padding))
            .overflow_hidden()
            .bg(theme.background)
            .font_family(family)
            .text_size(font_size)
            .line_height(px(line_height))
            .text_color(theme.foreground)
            .child(measure)
            .when_some(announcement, |this, (n, text)| {
                this.child(
                    LiveRegion::new(("terminal-output", n), text)
                        .absolute()
                        .size_0()
                        .overflow_hidden(),
                )
            })
            .children(rows.into_iter().map(move |(text, styles)| {
                div()
                    .h(px(line_height))
                    .whitespace_nowrap()
                    .child(StyledText::new(text).with_highlights(styles))
            }))
            .children(overlays(
                bar,
                &completions,
                padding,
                cell_width,
                line_height,
                &theme,
            ))
            .when(exited, |this| {
                let text = match &error {
                    Some(err) => t_with("terminal.failed", &[("error", err)]),
                    None => t("terminal.exited"),
                };
                this.child(div().text_color(theme.muted_foreground).child(text))
            })
    }
}

/// Lo que se pinta encima de la rejilla: la barra del cursor y la lista de
/// candidatos de la última vez que se completó.
fn overlays(
    bar: Option<(usize, usize)>,
    completions: &str,
    padding: f32,
    cell_width: f32,
    line_height: f32,
    theme: &gpui::component::Theme,
) -> Vec<gpui::AnyElement> {
    let mut elements = Vec::new();
    if let Some((line, column)) = bar {
        #[allow(clippy::cast_precision_loss, reason = "columnas y filas pequeñas")]
        let (left, top) = (
            padding + column as f32 * cell_width,
            padding + line as f32 * line_height,
        );
        elements.push(
            div()
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(2.))
                .h(px(line_height))
                .bg(theme.primary)
                .into_any_element(),
        );
    }
    if !completions.is_empty() {
        elements.push(
            div()
                .absolute()
                .bottom_0()
                .left_0()
                .right_0()
                .px(px(padding))
                .bg(theme.secondary)
                .text_color(theme.secondary_foreground)
                .border_t_1()
                .border_color(theme.border)
                .whitespace_nowrap()
                .overflow_hidden()
                .child(completions.to_owned())
                .into_any_element(),
        );
    }
    elements
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::AppContext as _;

    fn options(cwd: &str) -> TerminalOptions {
        TerminalOptions {
            cwd: PathBuf::from(cwd),
            shell: None,
            font_size: 13.0,
            line_height: 1.35,
            scrollback: 1000,
            announce_output: false,
            command: None,
            font_family: None,
            cursor: CursorShape::Block,
            shell_after_command: false,
        }
    }

    /// Las preferencias cambian una terminal abierta sin tocar lo que corre
    /// en ella.
    #[gpui_kit::test]
    fn an_open_terminal_follows_the_preferences(cx: &mut gpui_kit::TestAppContext) {
        let first = TerminalOptions {
            command: Some(vec!["agente".into()]),
            shell_after_command: true,
            ..options("/repo")
        };
        let view = cx.update(|cx| cx.new(|cx| TerminalView::without_shell(&first, cx)));
        let next = TerminalOptions {
            font_size: 16.0,
            line_height: 1.8,
            font_family: Some("  ".into()),
            cursor: CursorShape::Bar,
            ..options("")
        };
        view.update(cx, |view, cx| {
            view.restyle(&next, cx);
            assert!((view.font_size - 16.0).abs() < f32::EPSILON);
            assert!((view.line_ratio - 1.8).abs() < f32::EPSILON);
            assert_eq!(view.font_family, None);
            assert_eq!(view.cursor_shape, CursorShape::Bar);
            assert_eq!(view.options.cwd, first.cwd);
            assert_eq!(view.options.command, first.command);
            assert!(view.options.shell_after_command);
        });
    }

    #[test]
    fn cmd_enters_network_folders_with_pushd() {
        let unc = Path::new(r"\\srv\share\repo");
        assert_eq!(
            cmd_in_network_dir("cmd.exe", &[], unc),
            Some([
                "/K".to_owned(),
                "pushd".to_owned(),
                r"\\srv\share\repo".to_owned()
            ])
        );
        assert_eq!(cmd_in_network_dir("cmd.exe", &["/C".to_owned()], unc), None);
        assert_eq!(cmd_in_network_dir("pwsh.exe", &[], unc), None);
        assert_eq!(
            cmd_in_network_dir("cmd.exe", &[], Path::new(r"C:\repo")),
            None
        );
    }

    #[test]
    fn the_console_default_title_is_not_a_title() {
        assert!(is_console_default_title(r"C:\WINDOWS\System32\wsl.exe"));
        assert!(is_console_default_title(
            r"c:\Program Files\PowerShell\7\pwsh.EXE"
        ));
        assert!(!is_console_default_title("ana@pc: ~/repo"));
        assert!(!is_console_default_title(r"C:\repo"));
        assert!(!is_console_default_title("vim notas.exe"));
    }

    #[test]
    fn wsl_folders_open_the_distribution_shell() {
        let cwd = r"\\wsl.localhost\Ubuntu\home\ana\repo";
        let wsl = freekraken_git::wsl::wsl_path(std::path::Path::new(cwd));
        let words = |v: &[&str]| v.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
        let mut opts = options(cwd);
        assert_eq!(
            program_for(&opts, wsl.as_ref()),
            Some((
                "wsl.exe".to_owned(),
                words(&["-d", "Ubuntu", "--cd", "/home/ana/repo"])
            ))
        );
        // El shell configurado es de Windows: en WSL no se usa.
        opts.shell = Some("pwsh.exe -NoLogo".into());
        assert_eq!(program_for(&opts, wsl.as_ref()).unwrap().0, "wsl.exe");
        assert_eq!(
            program_for(&opts, None),
            Some(("pwsh.exe".to_owned(), words(&["-NoLogo"])))
        );
        // Un agente se lanza tal cual fuera de WSL y, en WSL, dentro de la
        // distribución.
        opts.command = Some(words(&["agente", "tarea"]));
        assert_eq!(
            program_for(&opts, None),
            Some(("agente".to_owned(), words(&["tarea"])))
        );
        let (program, args) = program_for(&opts, wsl.as_ref()).unwrap();
        assert_eq!(program, "wsl.exe");
        assert_eq!(
            args[..5],
            words(&["-d", "Ubuntu", "--cd", "/home/ana/repo", "-e"])
        );
        assert_eq!(args[args.len() - 2..], words(&["agente", "tarea"]));
        assert_eq!(program_for(&options("/srv/repo"), None), None);
    }

    #[test]
    fn window_size_matches_the_grid() {
        let size = window_size(
            GridSize {
                columns: 80,
                lines: 24,
            },
            13.0,
            1.35,
        );
        assert_eq!((size.num_cols, size.num_lines), (80, 24));
        assert_eq!(size.cell_height, 18);
    }

    fn grid() -> GridSize {
        GridSize {
            columns: 20,
            lines: 4,
        }
    }

    #[test]
    fn positions_map_to_cells() {
        let cell = (10.0, 20.0);
        let at = |x: f32, y: f32, offset| grid_point(point(px(x), px(y)), cell, grid(), offset);
        assert_eq!(
            at(0.0, 0.0, 0),
            (GridPoint::new(Line(0), Column(0)), Side::Left)
        );
        assert_eq!(
            at(17.0, 45.0, 0),
            (GridPoint::new(Line(2), Column(1)), Side::Right)
        );
        // Fuera de la rejilla se queda en el borde.
        assert_eq!(
            at(500.0, 500.0, 0),
            (GridPoint::new(Line(3), Column(19)), Side::Right)
        );
        assert_eq!(
            at(-5.0, -5.0, 0),
            (GridPoint::new(Line(0), Column(0)), Side::Left)
        );
        // Con el historial desplazado, la primera fila visible es una línea
        // anterior.
        assert_eq!(at(0.0, 0.0, 3).0, GridPoint::new(Line(-3), Column(0)));
    }

    #[test]
    fn the_reader_gets_the_history_and_the_new_lines() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::vte::ansi::Processor;

        let config = Config {
            scrolling_history: 100,
            ..Config::default()
        };
        let mut term = Term::new(config, &grid(), VoidListener);
        let mut parser: Processor = Processor::new();
        for n in 1..=10 {
            parser.advance(&mut term, format!("línea {n}\r\n").as_bytes());
        }
        parser.advance(&mut term, "$ git log".as_bytes());
        // En pantalla (4 filas): 8, 9, 10 y el prompt; encima, 1 a 7.
        let history = history_above(term.grid(), 5);
        assert_eq!(
            history,
            ["línea 3", "línea 4", "línea 5", "línea 6", "línea 7"]
        );
        // Desplazada la vista, el historial expuesto es el que queda encima.
        term.scroll_display(Scroll::Delta(2));
        assert_eq!(
            history_above(term.grid(), 100),
            ["línea 1", "línea 2", "línea 3", "línea 4", "línea 5"]
        );
        term.scroll_display(Scroll::Bottom);

        let (lines, input) = output_snapshot(&term).unwrap();
        assert_eq!(lines.len(), 10);
        assert_eq!(lines.last().map(String::as_str), Some("línea 10"));
        assert_eq!(input, "$ git log");

        // Con un programa a pantalla completa no se mira.
        parser.advance(&mut term, b"\x1b[?1049h");
        assert_eq!(output_snapshot(&term), None);

        let said = a11y::Announcement {
            total: 7,
            lines: vec!["a".into(), "b".into(), "c".into()],
        };
        assert!(announcement_text(&said).contains('7'));
        let short = a11y::Announcement {
            total: 1,
            lines: vec!["hecho".into()],
        };
        assert_eq!(announcement_text(&short), "hecho");
    }

    #[test]
    fn selections_copy_the_text_under_the_pointer() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::vte::ansi::Processor;

        let mut term = Term::new(Config::default(), &grid(), VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, b"git status\r\nhola mundo");
        let cell = (10.0, 20.0);
        let at = |x: f32, y: f32| grid_point(point(px(x), px(y)), cell, grid(), 0);

        // Arrastre desde la «h» hasta el final de «hola».
        let (start, side) = at(1.0, 25.0);
        let mut selection = Selection::new(selection_kind(1), start, side);
        let (end, side) = at(38.0, 25.0);
        selection.update(end, side);
        term.selection = Some(selection);
        assert_eq!(term.selection_to_string().as_deref(), Some("hola"));

        // Doble clic: la palabra entera.
        let (word, side) = at(72.0, 25.0);
        term.selection = Some(Selection::new(selection_kind(2), word, side));
        assert_eq!(term.selection_to_string().as_deref(), Some("mundo"));

        // Triple clic: la línea.
        let (line, side) = at(0.0, 5.0);
        term.selection = Some(Selection::new(selection_kind(3), line, side));
        assert_eq!(term.selection_to_string().as_deref(), Some("git status\n"));
    }
}
