//! Texto de la terminal para el lector de pantalla.
//!
//! Cada línea se expone como un nodo `TextRun` hijo del nodo `Terminal`, de
//! modo que el lector puede recorrerla línea a línea, palabra a palabra o
//! carácter a carácter, y el cursor de la terminal se publica como la
//! posición del cursor de texto. Además de lo que hay en pantalla se exponen
//! las últimas [`HISTORY_LINES`] líneas del historial que quedan por encima,
//! para leerlas sin desplazar la vista.
//!
//! [`Announcer`] decide cuándo y qué anunciar de la salida nueva: espera a
//! que el programa deje de escribir un momento, deja un mínimo entre anuncios y resume
//! las salidas largas en cuántas líneas son y las últimas.

use std::time::{Duration, Instant};

use gpui::A11ySubtreeBuilder;
use gpui::accesskit::{Node, Role, TextPosition, TextSelection};

/// Una línea preparada para el árbol de accesibilidad.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Line {
    /// Texto sin los espacios de relleno del final; termina en `\n` salvo la
    /// última, para que cada línea sea un párrafo propio.
    pub text: String,
    /// Bytes UTF-8 de cada carácter, como pide AccessKit.
    pub lengths: Vec<u8>,
    /// Índices de carácter donde empieza cada palabra, si caben en `u8`.
    pub word_starts: Option<Vec<u8>>,
}

/// Prepara las filas visibles: quita el relleno del final de cada línea y las
/// líneas vacías finales, salvo la del cursor. Devuelve también el cursor
/// como `(línea, carácter)` dentro del resultado.
pub(crate) fn lines(
    rows: &[&str],
    cursor: Option<(usize, usize)>,
) -> (Vec<Line>, Option<(usize, usize)>) {
    let last_text = rows.iter().rposition(|r| !r.trim_end().is_empty());
    let keep = match (last_text, cursor) {
        (Some(text), Some((row, _))) => text.max(row) + 1,
        (Some(text), None) => text + 1,
        (None, Some((row, _))) => row + 1,
        (None, None) => 0,
    }
    .min(rows.len());
    let mut out = Vec::with_capacity(keep);
    for (ix, row) in rows[..keep].iter().enumerate() {
        let mut text = row.trim_end().to_owned();
        if ix + 1 < keep {
            text.push('\n');
        }
        let lengths = text
            .chars()
            .map(|c| u8::try_from(c.len_utf8()).unwrap_or(4))
            .collect();
        let word_starts = word_starts(&text);
        out.push(Line {
            text,
            lengths,
            word_starts,
        });
    }
    let cursor = cursor.filter(|(row, _)| *row < keep).map(|(row, column)| {
        let line = &out[row];
        // El cursor puede estar en el relleno: se ancla al final del texto.
        let visible = line.lengths.len() - usize::from(line.text.ends_with('\n'));
        (row, column.min(visible))
    });
    (out, cursor)
}

/// Índices de los caracteres que empiezan palabra. `None` si la línea es tan
/// larga que no caben en `u8` (AccessKit los limita así); el lector usa
/// entonces sus propias reglas.
fn word_starts(text: &str) -> Option<Vec<u8>> {
    let mut starts = Vec::new();
    let mut previous_space = true;
    for (ix, c) in text.chars().enumerate() {
        let space = c.is_whitespace();
        if previous_space && !space {
            starts.push(u8::try_from(ix).ok()?);
        }
        previous_space = space;
    }
    Some(starts)
}

/// Añade las líneas como hijos sintéticos del nodo de la terminal.
pub(crate) fn build(
    builder: &mut A11ySubtreeBuilder,
    lines: &[Line],
    cursor: Option<(usize, usize)>,
) {
    let mut ids = Vec::with_capacity(lines.len());
    for (ix, line) in lines.iter().enumerate() {
        let id = builder.synthetic_node_id(ix as u64);
        builder.push_child(id, node(line));
        ids.push(id);
    }
    if let Some((row, column)) = cursor
        && let Some(&node) = ids.get(row)
    {
        let caret = TextPosition {
            node,
            character_index: column,
        };
        builder.parent_node().set_text_selection(TextSelection {
            anchor: caret,
            focus: caret,
        });
    }
}

fn node(line: &Line) -> Node {
    let mut node = Node::new(Role::TextRun);
    node.set_value(line.text.clone());
    node.set_character_lengths(line.lengths.clone());
    if let Some(starts) = &line.word_starts {
        node.set_word_starts(starts.clone());
    }
    node
}

/// Líneas del historial (fuera de pantalla) que se exponen al lector.
pub(crate) const HISTORY_LINES: usize = 300;

/// Silencio que se espera tras la última salida antes de anunciarla.
const QUIET: Duration = Duration::from_millis(400);
/// Mínimo entre dos anuncios.
const MIN_GAP: Duration = Duration::from_secs(2);
/// Con salida continua, lo más que se espera para anunciar algo.
const MAX_WAIT: Duration = Duration::from_secs(4);
/// Líneas que se leen de una salida larga (las últimas).
const SPOKEN_LINES: usize = 3;
/// Caracteres que se leen de cada línea.
const LINE_CHARS: usize = 100;
/// Líneas de la salida anterior que se buscan en la nueva para saber dónde
/// empieza lo nuevo.
const ANCHOR_LINES: usize = 3;

/// Qué anunciar de la salida nueva.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Announcement {
    /// Líneas nuevas con texto (al menos; si el historial que se mira se
    /// quedó corto, puede haber más).
    pub total: usize,
    /// Las últimas, recortadas.
    pub lines: Vec<String>,
}

/// Ritmo y contenido de los anuncios de salida nueva. No mira el reloj ni la
/// terminal: recibe la hora y las líneas, y así se prueba solo.
#[derive(Debug, Default)]
pub(crate) struct Announcer {
    /// Líneas terminadas (por encima del cursor) en el último vistazo.
    previous: Option<Vec<String>>,
    /// Lo que había en la línea del cursor en el último vistazo: lo que el
    /// usuario estaba escribiendo, que el lector ya leyó al teclearlo.
    previous_input: String,
    /// Primera salida sin anunciar.
    first_pending: Option<Instant>,
    /// Última salida recibida.
    last_output: Option<Instant>,
    last_announce: Option<Instant>,
}

impl Announcer {
    /// Llegó salida del programa.
    pub fn output(&mut self, now: Instant) {
        self.first_pending.get_or_insert(now);
        self.last_output = Some(now);
    }

    /// Cuánto falta para mirar la salida pendiente; `None` si no hay.
    pub fn wait(&self, now: Instant) -> Option<Duration> {
        let first = self.first_pending?;
        let last = self.last_output.unwrap_or(first);
        let settled = (last + QUIET).min(first + MAX_WAIT);
        let ready = self
            .last_announce
            .map_or(settled, |announced| settled.max(announced + MIN_GAP));
        Some(ready.saturating_duration_since(now))
    }

    /// Olvida lo visto: el próximo vistazo no anuncia nada (por ejemplo, al
    /// activarse el lector de pantalla con la terminal ya llena).
    pub fn reset(&mut self) {
        self.previous = None;
        self.previous_input.clear();
        self.first_pending = None;
        self.last_output = None;
    }

    /// Mira las líneas terminadas y la del cursor, y dice qué anunciar. El
    /// primer vistazo solo toma nota.
    pub fn take(&mut self, now: Instant, lines: Vec<String>, input: &str) -> Option<Announcement> {
        self.first_pending = None;
        self.last_output = None;
        let previous = self.previous.replace(lines);
        let previous_input = std::mem::replace(&mut self.previous_input, input.trim().to_owned());
        let (Some(previous), Some(current)) = (previous, self.previous.as_deref()) else {
            return None;
        };
        let mut fresh = new_lines(&previous, current);
        // La línea que el usuario escribió (el prompt con su orden) ya la
        // leyó al teclearla.
        if !previous_input.is_empty()
            && fresh
                .first()
                .is_some_and(|first| first.trim().starts_with(&previous_input))
        {
            fresh = &fresh[1..];
        }
        let spoken: Vec<&str> = fresh
            .iter()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .collect();
        if spoken.is_empty() {
            return None;
        }
        self.last_announce = Some(now);
        let tail = &spoken[spoken.len().saturating_sub(SPOKEN_LINES)..];
        Some(Announcement {
            total: spoken.len(),
            lines: tail.iter().map(|l| shorten(l)).collect(),
        })
    }
}

/// Las líneas de `current` que no estaban en `previous`: lo que sigue a la
/// última aparición de las últimas líneas de `previous`. Si no aparecen (se
/// borró la pantalla o salió más de lo que se mira), todas.
fn new_lines<'a>(previous: &[String], current: &'a [String]) -> &'a [String] {
    let anchor = &previous[previous.len().saturating_sub(ANCHOR_LINES)..];
    if anchor.is_empty() {
        return current;
    }
    (anchor.len()..=current.len())
        .rev()
        .find(|&end| current[end - anchor.len()..end] == *anchor)
        .map_or(current, |end| &current[end..])
}

/// Recorta una línea larga a [`LINE_CHARS`] caracteres.
fn shorten(line: &str) -> String {
    if line.chars().count() <= LINE_CHARS {
        return line.to_owned();
    }
    let mut out: String = line.chars().take(LINE_CHARS).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn texts(lines: &[Line]) -> Vec<&str> {
        lines.iter().map(|l| l.text.as_str()).collect()
    }

    #[test]
    fn padding_and_trailing_blank_lines_are_dropped() {
        let rows = ["$ git status   ", "En la rama main ", "$ ", "   ", ""];
        let (out, cursor) = lines(&rows, Some((2, 2)));
        assert_eq!(texts(&out), ["$ git status\n", "En la rama main\n", "$"]);
        // El cursor tras «$ » cae en el relleno: se ancla al final.
        assert_eq!(cursor, Some((2, 1)));
    }

    #[test]
    fn the_cursor_line_is_kept_even_if_empty() {
        let rows = ["hola", "", "", ""];
        let (out, cursor) = lines(&rows, Some((2, 0)));
        assert_eq!(texts(&out), ["hola\n", "\n", ""]);
        assert_eq!(cursor, Some((2, 0)));
        let (out, cursor) = lines(&["", ""], None);
        assert!(out.is_empty());
        assert_eq!(cursor, None);
    }

    #[test]
    fn lengths_and_words_follow_the_characters() {
        let (out, _) = lines(&["añade «ñ»  ok"], None);
        let line = &out[0];
        assert_eq!(line.lengths.len(), line.text.chars().count());
        assert_eq!(
            line.lengths.iter().map(|&n| usize::from(n)).sum::<usize>(),
            line.text.len()
        );
        assert_eq!(line.word_starts.as_deref(), Some(&[0u8, 6, 11][..]));
        let long = "x ".repeat(200);
        let (out, _) = lines(&[long.as_str()], None);
        assert_eq!(out[0].word_starts, None);
    }

    fn owned(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|&l| l.to_owned()).collect()
    }

    #[test]
    fn new_output_is_announced_once_after_a_pause() {
        let start = Instant::now();
        let mut announcer = Announcer::default();
        assert_eq!(announcer.wait(start), None);
        // El primer vistazo solo toma nota de lo que ya había.
        announcer.output(start);
        assert_eq!(announcer.wait(start), Some(QUIET));
        assert_eq!(
            announcer.take(start, owned(&["Bienvenida"]), "$ git status"),
            None
        );

        // Al pulsar Intro, la orden pasa arriba y llega su salida: la orden
        // no se repite, la salida sí.
        let later = start + Duration::from_secs(5);
        announcer.output(later);
        announcer.output(later + Duration::from_millis(300));
        assert_eq!(
            announcer.wait(later + Duration::from_millis(300)),
            Some(QUIET)
        );
        let lines = owned(&[
            "Bienvenida",
            "$ git status",
            "En la rama main",
            "",
            "nada para hacer commit",
        ]);
        let said = announcer.take(later + Duration::from_secs(1), lines.clone(), "$");
        assert_eq!(
            said,
            Some(Announcement {
                total: 2,
                lines: owned(&["En la rama main", "nada para hacer commit"]),
            })
        );
        // Sin cambios, nada.
        assert_eq!(
            announcer.take(later + Duration::from_secs(9), lines, "$"),
            None
        );
    }

    #[test]
    fn announcements_are_spaced_and_long_output_is_summarized() {
        let start = Instant::now();
        let mut announcer = Announcer::default();
        announcer.output(start);
        announcer.take(start, Vec::new(), "");
        announcer.output(start);
        let said = announcer.take(start, owned(&["uno"]), "").unwrap();
        assert_eq!(said.total, 1);

        // Justo después del anuncio, la siguiente espera al mínimo entre
        // anuncios aunque la salida ya calló.
        announcer.output(start + Duration::from_millis(100));
        assert_eq!(
            announcer.wait(start + Duration::from_millis(600)),
            MIN_GAP.checked_sub(Duration::from_millis(600))
        );
        // Con salida continua no se espera indefinidamente.
        let mut streaming = Announcer::default();
        streaming.output(start);
        for ms in (0..10_000).step_by(100) {
            streaming.output(start + Duration::from_millis(ms));
        }
        assert_eq!(
            streaming.wait(start + Duration::from_secs(10)),
            Some(Duration::ZERO)
        );

        let many: Vec<String> = (1..=40).map(|n| format!("línea {n}")).collect();
        let mut lines = owned(&["uno"]);
        lines.extend(many);
        lines.push("x".repeat(300));
        let said = announcer
            .take(start + Duration::from_secs(3), lines, "")
            .unwrap();
        assert_eq!(said.total, 41);
        assert_eq!(said.lines.len(), SPOKEN_LINES);
        assert_eq!(said.lines[0], "línea 39");
        assert_eq!(said.lines[2].chars().count(), LINE_CHARS + 1);
    }

    #[test]
    fn a_cleared_screen_counts_as_all_new_and_reset_starts_over() {
        let previous = owned(&["a", "b", "c"]);
        let current = owned(&["d", "e"]);
        assert_eq!(new_lines(&previous, &current), &current[..]);
        // Líneas repetidas: cuenta desde la última vez que aparece el ancla.
        let previous = owned(&["ok", "ok"]);
        let current = owned(&["ok", "ok", "ok", "fin"]);
        assert_eq!(new_lines(&previous, &current), &owned(&["fin"])[..]);

        let start = Instant::now();
        let mut announcer = Announcer::default();
        announcer.take(start, owned(&["a"]), "");
        announcer.reset();
        assert_eq!(announcer.take(start, owned(&["a", "b"]), ""), None);
    }
}
