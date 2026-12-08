//! Conflictos de merge: el texto con marcas partido en tramos comunes y
//! bloques en conflicto, la elección por bloque o por línea de cada bloque
//! y los tipos de conflicto que no son de texto (binario, submódulo, un lado
//! borrado).
//!
//! Además de las marcas de `git` (`<<<<<<<`, `|||||||`, `=======`,
//! `>>>>>>>`), se entienden las propias de Jujutsu, que puede tener más de
//! dos lados: entre `<<<<<<<` y `>>>>>>>`, cada lado entero tras `+++++++`,
//! cada base tras `-------` y, en su estilo por defecto, un lado como diff
//! desde su base tras `%%%%%%%` (con líneas `-`, `+` y ` `). Las marcas
//! pueden ser más largas que siete caracteres si el texto tiene líneas que
//! se les parecen.

use crate::Oid;

/// Un bloque en conflicto: las líneas de cada lado, con su fin de línea.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictHunk {
    pub ours: Vec<String>,
    /// La base común, si el texto viene en estilo diff3.
    pub base: Option<Vec<String>>,
    pub theirs: Vec<String>,
    /// Lados a partir del tercero (conflictos de Jujutsu con más de dos).
    pub extra: Vec<Vec<String>>,
    /// Las líneas de marca tal cual (`<<<<<<< x`, `||||||| y`, `=======`,
    /// `>>>>>>> z`), para volver a escribir un bloque sin decidir.
    markers: [String; 4],
    /// El bloque tal cual, con sus marcas, si no es del estilo de `git`:
    /// sin decidir se vuelve a escribir igual.
    raw: Option<Vec<String>>,
}

impl ConflictHunk {
    /// Número de lados (dos, salvo en conflictos de Jujutsu).
    pub fn side_count(&self) -> usize {
        2 + self.extra.len()
    }

    /// Líneas del lado `side` (0 es el actual, 1 el entrante y 2 en
    /// adelante, los demás).
    pub fn side(&self, side: usize) -> &[String] {
        match side {
            0 => &self.ours,
            1 => &self.theirs,
            n => self.extra.get(n - 2).map_or(&[], Vec::as_slice),
        }
    }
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
    /// Las líneas de los lados a partir del tercero.
    pub extra: Vec<Vec<bool>>,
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
    /// Lo nuestro seguido de lo suyo (y de los demás lados, si los hay).
    Both,
    /// Ninguno de los lados.
    Neither,
}

impl HunkChoice {
    /// Elección sin decidir para `hunk`.
    pub fn undecided(hunk: &ConflictHunk) -> Self {
        Self {
            ours: vec![false; hunk.ours.len()],
            theirs: vec![false; hunk.theirs.len()],
            extra: hunk
                .extra
                .iter()
                .map(|side| vec![false; side.len()])
                .collect(),
            decided: false,
            custom: None,
        }
    }

    /// Resuelve el bloque con un texto propio. Los saltos de línea se
    /// adaptan a los del bloque (`\r\n` si sus líneas lo usan) y se añade
    /// uno al final si las líneas del bloque lo llevaban.
    pub fn set_custom(&mut self, hunk: &ConflictHunk, text: &str) {
        let sample = hunk
            .ours
            .iter()
            .chain(&hunk.theirs)
            .chain(hunk.extra.iter().flatten());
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
        self.sides_mut().for_each(|side| side.fill(false));
        self.custom = Some(lines);
        self.decided = true;
    }

    /// Las elecciones de cada lado, en orden.
    fn sides_mut(&mut self) -> impl Iterator<Item = &mut Vec<bool>> {
        [&mut self.ours, &mut self.theirs]
            .into_iter()
            .chain(self.extra.iter_mut())
    }

    /// Las elecciones de cada lado, en orden.
    fn sides(&self) -> impl Iterator<Item = &Vec<bool>> {
        [&self.ours, &self.theirs].into_iter().chain(&self.extra)
    }

    /// Toma el bloque entero de un modo.
    pub fn pick(&mut self, pick: ConflictPick) {
        let keep = |side: usize| match pick {
            ConflictPick::Ours => side == 0,
            ConflictPick::Theirs => side == 1,
            ConflictPick::Both => true,
            ConflictPick::Neither => false,
        };
        for (ix, side) in self.sides_mut().enumerate() {
            side.fill(keep(ix));
        }
        self.custom = None;
        self.decided = true;
    }

    /// Toma entero solo el lado `side` (0 el actual, 1 el entrante, 2 en
    /// adelante los demás).
    pub fn pick_side(&mut self, side: usize) {
        for (ix, lines) in self.sides_mut().enumerate() {
            lines.fill(ix == side);
        }
        self.custom = None;
        self.decided = true;
    }

    /// Cambia una línea de un lado (`theirs` para el entrante).
    pub fn toggle(&mut self, theirs: bool, line: usize) {
        self.toggle_side(usize::from(theirs), line);
    }

    /// Cambia una línea del lado `side`.
    pub fn toggle_side(&mut self, side: usize, line: usize) {
        let lines = match side {
            0 => Some(&mut self.ours),
            1 => Some(&mut self.theirs),
            n => self.extra.get_mut(n - 2),
        };
        if let Some(value) = lines.and_then(|s| s.get_mut(line)) {
            *value = !*value;
            self.custom = None;
            self.decided = true;
        }
    }

    /// El lado que se tomó entero, si es solo uno.
    pub fn picked_side(&self) -> Option<usize> {
        if !self.decided || self.custom.is_some() {
            return None;
        }
        let mut full = None;
        for (ix, side) in self.sides().enumerate() {
            let all = side.iter().all(|v| *v);
            let none = side.iter().all(|v| !*v);
            match (all, none) {
                // Un lado sin elegir, o vacío, no decide nada.
                (_, true) => {}
                (true, false) if full.is_none() => full = Some(ix),
                _ => return None,
            }
        }
        full
    }

    /// El modo de bloque que coincide con la selección, si coincide con uno.
    pub fn as_pick(&self) -> Option<ConflictPick> {
        if !self.decided || self.custom.is_some() {
            return None;
        }
        let all = |side: &[bool]| side.iter().all(|v| *v);
        let none = |side: &[bool]| side.iter().all(|v| !*v);
        let extra_all = self.extra.iter().all(|s| all(s));
        let extra_none = self.extra.iter().all(|s| none(s));
        match (
            all(&self.ours),
            none(&self.ours),
            all(&self.theirs),
            none(&self.theirs),
        ) {
            (_, true, _, true) if extra_none => Some(ConflictPick::Neither),
            (true, _, _, true) if extra_none => Some(ConflictPick::Ours),
            (_, true, true, _) if extra_none => Some(ConflictPick::Theirs),
            (true, _, true, _) if extra_all => Some(ConflictPick::Both),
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

/// Largo de la marca de `ch` con la que empieza `line` (siete o más veces
/// `ch`, seguidas del fin de la línea o de un espacio).
fn marker_len(line: &str, ch: char) -> Option<usize> {
    let line = line.trim_end_matches(['\n', '\r']);
    let len = line.chars().take_while(|c| *c == ch).count();
    let rest = &line[len * ch.len_utf8()..];
    (len >= 7 && (rest.is_empty() || rest.starts_with(' '))).then_some(len)
}

/// La línea es una marca de `ch` de largo `len` exacto.
fn is_marker_of(line: &str, ch: char, len: usize) -> bool {
    marker_len(line, ch) == Some(len)
}

impl ConflictHunk {
    /// Un bloque a partir de sus líneas, marcas de apertura y cierre
    /// incluidas. `len` es el largo de las marcas.
    fn from_block(raw: Vec<String>, len: usize) -> Option<Self> {
        let inner = &raw[1..raw.len() - 1];
        let jj = inner
            .first()
            .is_some_and(|line| ['%', '+', '-'].iter().any(|c| is_marker_of(line, *c, len)));
        if jj {
            return Self::from_jj_block(raw, len);
        }
        let mut hunk = Self {
            ours: Vec::new(),
            base: None,
            theirs: Vec::new(),
            extra: Vec::new(),
            markers: Default::default(),
            raw: None,
        };
        raw[0].clone_into(&mut hunk.markers[0]);
        raw[raw.len() - 1].clone_into(&mut hunk.markers[3]);
        let mut in_theirs = false;
        for line in inner {
            if in_theirs {
                hunk.theirs.push(line.clone());
            } else if is_marker_of(line, '=', len) {
                line.clone_into(&mut hunk.markers[2]);
                in_theirs = true;
            } else if hunk.base.is_none() && is_marker_of(line, '|', len) {
                line.clone_into(&mut hunk.markers[1]);
                hunk.base = Some(Vec::new());
            } else if let Some(base) = &mut hunk.base {
                base.push(line.clone());
            } else {
                hunk.ours.push(line.clone());
            }
        }
        if !in_theirs {
            return None;
        }
        // Con marcas más largas, el bloque se vuelve a escribir tal cual.
        if len != 7 {
            hunk.raw = Some(raw);
        }
        Some(hunk)
    }

    /// Un bloque con las marcas de Jujutsu: lados enteros (`+++++++`),
    /// bases (`-------`) y diffs de una base a un lado (`%%%%%%%`, quizá
    /// seguida de una línea `\\\\\\\` con el lado), en el orden de sus
    /// lados.
    fn from_jj_block(raw: Vec<String>, len: usize) -> Option<Self> {
        #[derive(PartialEq)]
        enum Part {
            Diff { first: bool },
            Side,
            Base,
        }
        let mut sides: Vec<Vec<String>> = Vec::new();
        let mut bases: Vec<Vec<String>> = Vec::new();
        let mut part = None;
        for line in &raw[1..raw.len() - 1] {
            if is_marker_of(line, '%', len) {
                sides.push(Vec::new());
                bases.push(Vec::new());
                part = Some(Part::Diff { first: true });
                continue;
            }
            if part == Some(Part::Diff { first: true }) && is_marker_of(line, '\\', len) {
                part = Some(Part::Diff { first: false });
                continue;
            }
            if is_marker_of(line, '+', len) {
                sides.push(Vec::new());
                part = Some(Part::Side);
                continue;
            }
            if is_marker_of(line, '-', len) {
                bases.push(Vec::new());
                part = Some(Part::Base);
                continue;
            }
            match part.as_mut()? {
                Part::Diff { first } => {
                    *first = false;
                    let (side, base) = (sides.last_mut()?, bases.last_mut()?);
                    let mut chars = line.chars();
                    let rest = chars.as_str().get(1..).unwrap_or_default().to_owned();
                    match chars.next() {
                        Some(' ') => {
                            side.push(rest.clone());
                            base.push(rest);
                        }
                        Some('+') => side.push(rest),
                        Some('-') => base.push(rest),
                        // Una línea vacía de contexto, sin su espacio.
                        Some('\n' | '\r') => {
                            side.push(line.clone());
                            base.push(line.clone());
                        }
                        _ => return None,
                    }
                }
                Part::Side => sides.last_mut()?.push(line.clone()),
                Part::Base => bases.last_mut()?.push(line.clone()),
            }
        }
        if sides.len() < 2 {
            return None;
        }
        let mut sides = sides.into_iter();
        let ours = sides.next()?;
        let theirs = sides.next()?;
        Some(Self {
            ours,
            base: bases.into_iter().next(),
            theirs,
            extra: sides.collect(),
            markers: Default::default(),
            raw: Some(raw),
        })
    }
}

impl ConflictDoc {
    /// Parte `text`. `None` si no hay bloques o las marcas están rotas.
    pub fn parse(text: &str) -> Option<Self> {
        let mut segments = Vec::new();
        let mut common = Vec::new();
        // Bloque abierto: sus líneas y el largo de sus marcas.
        let mut block: Option<(Vec<String>, usize)> = None;
        for line in text.split_inclusive('\n') {
            match &mut block {
                None => match marker_len(line, '<') {
                    Some(len) => {
                        if !common.is_empty() {
                            segments.push(Segment::Common(std::mem::take(&mut common)));
                        }
                        block = Some((vec![line.to_owned()], len));
                    }
                    None => common.push(line.to_owned()),
                },
                Some((lines, len)) => {
                    lines.push(line.to_owned());
                    if is_marker_of(line, '>', *len) {
                        let (lines, len) = block.take()?;
                        segments.push(Segment::Conflict(ConflictHunk::from_block(lines, len)?));
                    }
                }
            }
        }
        if block.is_some() {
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
                        for (side, picks) in hunk.extra.iter().zip(&choice.extra) {
                            lines.extend(picked(side, picks));
                        }
                        push_lines(&mut out, &lines);
                    } else if let Some(raw) = &hunk.raw {
                        out.extend(raw.iter().map(String::as_str));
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

    /// Conflicto de tres lados en el estilo por defecto de Jujutsu: un lado
    /// como diff desde su base y los otros dos enteros.
    const JJ_DIFF: &str = "uno\n<<<<<<< conflict 1 of 1\n%%%%%%% diff from: aaa \"base\"\n\\\\\\\\\\\\\\        to: bbb \"lado 1\"\n-b\n+b1\n c\n+++++++ ccc \"lado 2\"\nb2\nc\n------- ddd \"base 2\"\nb\nc\n+++++++ eee \"lado 3\"\nb3\nc\n>>>>>>> conflict 1 of 1 ends\ndos\n";

    /// El mismo en el estilo de instantáneas, con marcas más largas.
    const JJ_SNAPSHOT: &str = "<<<<<<<<<<< conflict 1 of 1\n+++++++++++ lado 1\nb1\n----------- base\nb\n+++++++++++ lado 2\n+++++++\n----------- base 2\nb\n+++++++++++ lado 3\nb3\n>>>>>>>>>>> conflict 1 of 1 ends\n";

    #[test]
    fn jj_blocks_are_split_into_their_sides() {
        let doc = ConflictDoc::parse(JJ_DIFF).unwrap();
        let hunk = doc.conflicts().next().unwrap();
        assert_eq!(hunk.side_count(), 3);
        assert_eq!(hunk.ours, ["b1\n", "c\n"]);
        assert_eq!(
            hunk.base.as_deref(),
            Some(&["b\n".to_owned(), "c\n".to_owned()][..])
        );
        assert_eq!(hunk.theirs, ["b2\n", "c\n"]);
        assert_eq!(hunk.side(2), ["b3\n", "c\n"]);
        assert!(hunk.side(3).is_empty());
        // Sin decidir, el bloque se escribe con las marcas de jj.
        assert_eq!(doc.render(&doc.undecided()), JJ_DIFF);

        let doc = ConflictDoc::parse(JJ_SNAPSHOT).unwrap();
        let hunk = doc.conflicts().next().unwrap();
        assert_eq!(hunk.ours, ["b1\n"]);
        // Una línea que parece una marca, pero más corta, es contenido.
        assert_eq!(hunk.theirs, ["+++++++\n"]);
        assert_eq!(hunk.extra, [vec!["b3\n".to_owned()]]);
        assert_eq!(doc.render(&doc.undecided()), JJ_SNAPSHOT);
        // Un bloque de jj con un solo lado no es válido.
        assert_eq!(
            ConflictDoc::parse("<<<<<<< x\n+++++++ a\nz\n>>>>>>> y\n"),
            None
        );
    }

    #[test]
    fn every_side_of_a_jj_block_can_be_picked() {
        let doc = ConflictDoc::parse(JJ_DIFF).unwrap();
        let mut choices = doc.undecided();
        choices[0].pick_side(2);
        assert_eq!(doc.render(&choices), "uno\nb3\nc\ndos\n");
        assert_eq!(choices[0].picked_side(), Some(2));
        assert_eq!(choices[0].as_pick(), None);
        choices[0].pick(ConflictPick::Both);
        assert_eq!(doc.render(&choices), "uno\nb1\nc\nb2\nc\nb3\nc\ndos\n");
        assert_eq!(choices[0].as_pick(), Some(ConflictPick::Both));
        assert_eq!(choices[0].picked_side(), None);
        choices[0].pick(ConflictPick::Theirs);
        assert_eq!(choices[0].as_pick(), Some(ConflictPick::Theirs));
        assert_eq!(choices[0].picked_side(), Some(1));
        choices[0].toggle_side(2, 0);
        assert_eq!(doc.render(&choices), "uno\nb2\nc\nb3\ndos\n");
        assert_eq!(choices[0].as_pick(), None);
        // Un lado que no existe no cambia nada.
        choices[0].toggle_side(7, 0);
        assert_eq!(doc.render(&choices), "uno\nb2\nc\nb3\ndos\n");
    }
}
