//! Conflictos de merge: el texto con marcas partido en tramos comunes y
//! bloques en conflicto, la elección por bloque o por línea de cada bloque
//! y los tipos de conflicto que no son de texto (binario, submódulo, un lado
//! borrado).

use crate::Oid;

/// Un bloque en conflicto: las líneas de cada lado, con su fin de línea.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictHunk {
    pub ours: Vec<String>,
    /// La base común, si el texto viene en estilo diff3.
    pub base: Option<Vec<String>>,
    pub theirs: Vec<String>,
    /// Las líneas de marca tal cual (`<<<<<<< x`, `||||||| y`, `=======`,
    /// `>>>>>>> z`), para volver a escribir un bloque sin decidir.
    markers: [String; 4],
}

/// Un tramo del archivo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Segment {
    Common(Vec<String>),
    Conflict(ConflictHunk),
}

/// El archivo con marcas de conflicto, partido en tramos.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConflictDoc {
    pub segments: Vec<Segment>,
}

/// Qué se conserva de un bloque: cada línea de cada lado por separado.
/// Las líneas elegidas van primero las nuestras y después las suyas, cada
/// grupo en su orden.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HunkChoice {
    pub ours: Vec<bool>,
    pub theirs: Vec<bool>,
    /// Se eligió algo (aunque sea no conservar nada). Un bloque sin decidir
    /// se escribe con sus marcas.
    pub decided: bool,
    /// Texto propio para el bloque en lugar de las líneas elegidas (por
    /// ejemplo, una propuesta aceptada), ya partido en líneas con su fin.
    pub custom: Option<Vec<String>>,
}

/// Resolución de un bloque entero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictPick {
    Ours,
    Theirs,
    /// Lo nuestro seguido de lo suyo.
    Both,
    /// Ninguno de los dos lados.
    Neither,
}

impl HunkChoice {
    /// Elección sin decidir para `hunk`.
    pub fn undecided(hunk: &ConflictHunk) -> Self {
        Self {
            ours: vec![false; hunk.ours.len()],
            theirs: vec![false; hunk.theirs.len()],
            decided: false,
            custom: None,
        }
    }

    /// Resuelve el bloque con un texto propio. Los saltos de línea se
    /// adaptan a los del bloque (`\r\n` si sus líneas lo usan) y se añade
    /// uno al final si las líneas del bloque lo llevaban.
    pub fn set_custom(&mut self, hunk: &ConflictHunk, text: &str) {
        let sample = hunk.ours.iter().chain(&hunk.theirs);
        let crlf = sample.clone().any(|line| line.ends_with("\r\n"));
        let ending = if crlf { "\r\n" } else { "\n" };
        let needs_final = sample
            .clone()
            .last()
            .is_none_or(|line| line.ends_with('\n'));
        let mut lines: Vec<String> = text
            .split_inclusive('\n')
            .map(|line| {
                let body = line.trim_end_matches(['\n', '\r']);
                if line.ends_with('\n') {
                    format!("{body}{ending}")
                } else {
                    body.to_owned()
                }
            })
            .collect();
        if needs_final
            && let Some(last) = lines.last_mut()
            && !last.ends_with('\n')
        {
            last.push_str(ending);
        }
        self.ours.iter_mut().for_each(|line| *line = false);
        self.theirs.iter_mut().for_each(|line| *line = false);
        self.custom = Some(lines);
        self.decided = true;
    }

    /// Toma el bloque entero de un modo.
    pub fn pick(&mut self, pick: ConflictPick) {
        let (ours, theirs) = match pick {
            ConflictPick::Ours => (true, false),
            ConflictPick::Theirs => (false, true),
            ConflictPick::Both => (true, true),
            ConflictPick::Neither => (false, false),
        };
        self.ours.iter_mut().for_each(|line| *line = ours);
        self.theirs.iter_mut().for_each(|line| *line = theirs);
        self.custom = None;
        self.decided = true;
    }

    /// Cambia una línea de un lado (`theirs` para el entrante).
    pub fn toggle(&mut self, theirs: bool, line: usize) {
        let side = if theirs {
            &mut self.theirs
        } else {
            &mut self.ours
        };
        if let Some(value) = side.get_mut(line) {
            *value = !*value;
            self.custom = None;
            self.decided = true;
        }
    }

    /// El modo de bloque que coincide con la selección, si coincide con uno.
    pub fn as_pick(&self) -> Option<ConflictPick> {
        if !self.decided || self.custom.is_some() {
            return None;
        }
        let all = |side: &[bool]| side.iter().all(|v| *v);
        let none = |side: &[bool]| side.iter().all(|v| !*v);
        match (
            all(&self.ours),
            none(&self.ours),
            all(&self.theirs),
            none(&self.theirs),
        ) {
            (_, true, _, true) => Some(ConflictPick::Neither),
            (true, _, _, true) => Some(ConflictPick::Ours),
            (_, true, true, _) => Some(ConflictPick::Theirs),
            (true, _, true, _) => Some(ConflictPick::Both),
            _ => None,
        }
    }
}

fn is_marker(line: &str, marker: &str) -> bool {
    let line = line.trim_end_matches(['\n', '\r']);
    line.strip_prefix(marker)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
}

/// El texto tiene alguna marca de conflicto al principio de una línea.
pub fn has_conflict_markers(text: &str) -> bool {
    text.split_inclusive('\n').any(|line| {
        is_marker(line, "<<<<<<<") || is_marker(line, "=======") || is_marker(line, ">>>>>>>")
    })
}

impl ConflictDoc {
    /// Parte `text`. `None` si no hay bloques o las marcas están rotas.
    pub fn parse(text: &str) -> Option<Self> {
        enum State {
            Common,
            Ours,
            Base,
            Theirs,
        }
        let mut segments = Vec::new();
        let mut common = Vec::new();
        let mut state = State::Common;
        let mut hunk = ConflictHunk {
            ours: Vec::new(),
            base: None,
            theirs: Vec::new(),
            markers: Default::default(),
        };
        for line in text.split_inclusive('\n') {
            match state {
                State::Common if is_marker(line, "<<<<<<<") => {
                    if !common.is_empty() {
                        segments.push(Segment::Common(std::mem::take(&mut common)));
                    }
                    line.clone_into(&mut hunk.markers[0]);
                    state = State::Ours;
                }
                State::Common => common.push(line.to_owned()),
                State::Ours if is_marker(line, "|||||||") => {
                    line.clone_into(&mut hunk.markers[1]);
                    hunk.base = Some(Vec::new());
                    state = State::Base;
                }
                State::Ours | State::Base if is_marker(line, "=======") => {
                    line.clone_into(&mut hunk.markers[2]);
                    state = State::Theirs;
                }
                State::Ours => hunk.ours.push(line.to_owned()),
                State::Base => hunk.base.get_or_insert_with(Vec::new).push(line.to_owned()),
                State::Theirs if is_marker(line, ">>>>>>>") => {
                    line.clone_into(&mut hunk.markers[3]);
                    segments.push(Segment::Conflict(std::mem::replace(
                        &mut hunk,
                        ConflictHunk {
                            ours: Vec::new(),
                            base: None,
                            theirs: Vec::new(),
                            markers: Default::default(),
                        },
                    )));
                    state = State::Common;
                }
                State::Theirs => hunk.theirs.push(line.to_owned()),
            }
        }
        if !matches!(state, State::Common) {
            return None;
        }
        if !common.is_empty() {
            segments.push(Segment::Common(common));
        }
        let has_conflicts = segments
            .iter()
            .any(|segment| matches!(segment, Segment::Conflict(_)));
        has_conflicts.then_some(Self { segments })
    }

    /// Los bloques en conflicto, en orden.
    pub fn conflicts(&self) -> impl Iterator<Item = &ConflictHunk> {
        self.segments.iter().filter_map(|segment| match segment {
            Segment::Conflict(hunk) => Some(hunk),
            Segment::Common(_) => None,
        })
    }

    /// Una elección sin decidir por bloque.
    pub fn undecided(&self) -> Vec<HunkChoice> {
        self.conflicts().map(HunkChoice::undecided).collect()
    }

    /// El archivo con las elecciones aplicadas. Los bloques sin decidir (o
    /// sin elección en `choices`) se escriben con sus marcas.
    pub fn render(&self, choices: &[HunkChoice]) -> String {
        let mut out = String::new();
        let mut ix = 0;
        for segment in &self.segments {
            match segment {
                Segment::Common(lines) => out.extend(lines.iter().map(String::as_str)),
                Segment::Conflict(hunk) => {
                    if let Some(custom) = choices
                        .get(ix)
                        .filter(|c| c.decided)
                        .and_then(|c| c.custom.as_ref())
                    {
                        push_lines(&mut out, custom);
                    } else if let Some(choice) = choices.get(ix).filter(|c| c.decided) {
                        let picked = |lines: &[String], picks: &[bool]| {
                            lines
                                .iter()
                                .zip(picks)
                                .filter(|(_, keep)| **keep)
                                .map(|(line, _)| line.clone())
                                .collect::<Vec<_>>()
                        };
                        let mut lines = picked(&hunk.ours, &choice.ours);
                        lines.extend(picked(&hunk.theirs, &choice.theirs));
                        push_lines(&mut out, &lines);
                    } else {
                        out.push_str(&hunk.markers[0]);
                        out.extend(hunk.ours.iter().map(String::as_str));
                        if let Some(base) = &hunk.base {
                            out.push_str(&hunk.markers[1]);
                            out.extend(base.iter().map(String::as_str));
                        }
                        out.push_str(&hunk.markers[2]);
                        out.extend(hunk.theirs.iter().map(String::as_str));
                        out.push_str(&hunk.markers[3]);
                    }
                    ix += 1;
                }
            }
        }
        out
    }
}

/// Añade líneas que vienen de lados distintos: si una no acaba en salto de
/// línea (la última de su lado) y la sigue otra, se le pone uno.
fn push_lines(out: &mut String, lines: &[String]) {
    for (ix, line) in lines.iter().enumerate() {
        out.push_str(line);
        if ix + 1 < lines.len() && !line.ends_with('\n') {
            out.push('\n');
        }
    }
}

/// Una entrada del índice en conflicto (una etapa).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictStage {
    /// Modo de git (`100644`, `160000` en un submódulo…).
    pub mode: u32,
    pub oid: Oid,
    /// Tamaño del blob (no en submódulos).
    pub size: Option<u64>,
    /// Asunto del commit, en un submódulo cuyo repo está presente.
    pub summary: Option<String>,
}

impl ConflictStage {
    pub fn is_submodule(&self) -> bool {
        self.mode == 0o160_000
    }
}

/// Qué tipo de conflicto tiene un archivo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictKind {
    /// Texto con marcas: se resuelve por bloque o por línea.
    Text,
    /// Contenido binario: se elige un lado entero.
    Binary,
    /// Un submódulo apunta a commits distintos en cada lado.
    Submodule,
    /// Un lado borró el archivo y el otro lo cambió.
    Deleted,
}

/// Las etapas de un archivo en conflicto y su tipo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictInfo {
    pub kind: ConflictKind,
    pub base: Option<ConflictStage>,
    pub ours: Option<ConflictStage>,
    pub theirs: Option<ConflictStage>,
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFF3: &str = "uno\n<<<<<<< nuestro\nA1\nA2\n||||||| base\nB\n=======\nC1\nC2\n>>>>>>> suyo\ndos\n<<<<<<< nuestro\nX\n=======\nY\n>>>>>>> suyo\n";

    #[test]
    fn parses_common_and_conflicting_parts() {
        let doc = ConflictDoc::parse(DIFF3).unwrap();
        assert_eq!(doc.segments.len(), 4);
        let hunks: Vec<_> = doc.conflicts().collect();
        assert_eq!(hunks[0].ours, ["A1\n", "A2\n"]);
        assert_eq!(hunks[0].base.as_deref(), Some(&["B\n".to_owned()][..]));
        assert_eq!(hunks[0].theirs, ["C1\n", "C2\n"]);
        assert_eq!(hunks[1].base, None);
        // Sin decidir, el texto sale igual que entró.
        assert_eq!(doc.render(&doc.undecided()), DIFF3);
        assert!(has_conflict_markers(&doc.render(&doc.undecided())));
    }

    #[test]
    fn rejects_text_without_or_with_broken_markers() {
        assert_eq!(ConflictDoc::parse("hola\n"), None);
        assert_eq!(ConflictDoc::parse("<<<<<<< a\nx\n=======\ny\n"), None);
        // Una línea que solo empieza parecido no es una marca.
        assert!(!has_conflict_markers("<<<<<<<<x\n========\n"));
    }

    #[test]
    fn picks_whole_blocks() {
        let doc = ConflictDoc::parse(DIFF3).unwrap();
        let mut choices = doc.undecided();
        choices[0].pick(ConflictPick::Both);
        choices[1].pick(ConflictPick::Theirs);
        assert_eq!(doc.render(&choices), "uno\nA1\nA2\nC1\nC2\ndos\nY\n");
        assert_eq!(choices[0].as_pick(), Some(ConflictPick::Both));
        choices[0].pick(ConflictPick::Neither);
        assert_eq!(doc.render(&choices), "uno\ndos\nY\n");
        assert_eq!(choices[0].as_pick(), Some(ConflictPick::Neither));
    }

    #[test]
    fn picks_single_lines_of_each_side() {
        let doc = ConflictDoc::parse(DIFF3).unwrap();
        let mut choices = doc.undecided();
        choices[0].toggle(false, 1);
        choices[0].toggle(true, 0);
        choices[1].pick(ConflictPick::Ours);
        assert_eq!(doc.render(&choices), "uno\nA2\nC1\ndos\nX\n");
        assert_eq!(choices[0].as_pick(), None);
        // Quitar la única línea elegida deja el bloque decidido y vacío.
        choices[1].toggle(false, 0);
        assert_eq!(doc.render(&choices), "uno\nA2\nC1\ndos\n");
        assert!(!has_conflict_markers(&doc.render(&choices)));
    }

    #[test]
    fn blocks_take_custom_text_until_something_else_is_picked() {
        let doc = ConflictDoc::parse(DIFF3).unwrap();
        let hunks: Vec<_> = doc.conflicts().cloned().collect();
        let mut choices = doc.undecided();
        choices[0].set_custom(&hunks[0], "A1\nC2");
        choices[1].pick(ConflictPick::Ours);
        // Se añade el salto de línea final que llevaban las líneas.
        assert_eq!(doc.render(&choices), "uno\nA1\nC2\ndos\nX\n");
        assert!(choices[0].decided);
        assert_eq!(choices[0].as_pick(), None);
        // Elegir otra cosa olvida el texto propio.
        choices[0].pick(ConflictPick::Theirs);
        assert_eq!(doc.render(&choices), "uno\nC1\nC2\ndos\nX\n");
        choices[0].set_custom(&hunks[0], "");
        assert_eq!(doc.render(&choices), "uno\ndos\nX\n");
        choices[0].toggle(false, 0);
        assert_eq!(doc.render(&choices), "uno\nA1\ndos\nX\n");

        let crlf = ConflictDoc::parse("<<<<<<< a\r\nx\r\n=======\r\ny\r\n>>>>>>> b\r\n").unwrap();
        let hunk = crlf.conflicts().next().unwrap().clone();
        let mut choices = crlf.undecided();
        choices[0].set_custom(&hunk, "x\ny\n");
        assert_eq!(crlf.render(&choices), "x\r\ny\r\n");
    }

    #[test]
    fn joins_sides_that_end_without_a_newline() {
        let doc = ConflictDoc::parse("<<<<<<< a\nx\n=======\ny\n>>>>>>> b").unwrap();
        let mut choices = doc.undecided();
        choices[0].pick(ConflictPick::Both);
        assert_eq!(doc.render(&choices), "x\ny\n");
        let crlf = ConflictDoc::parse("<<<<<<< a\r\nx\r\n=======\r\ny\r\n>>>>>>> b\r\n").unwrap();
        let mut choices = crlf.undecided();
        choices[0].pick(ConflictPick::Theirs);
        assert_eq!(crlf.render(&choices), "y\r\n");
    }
}
