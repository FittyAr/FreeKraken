//! Lectura del progreso que `git --progress` escribe en stderr.
//!
//! Git reescribe la misma línea con `\r` («Receiving objects:  45% (9/20)»).
//! El nombre de la etapa depende del idioma de git, así que solo se confía en
//! el formato: texto, dos puntos y un porcentaje.

/// Avance de una operación de red.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    /// Etapa tal como la escribe git («Receiving objects»).
    pub stage: String,
    /// Porcentaje de la etapa, si git lo da.
    pub percent: Option<u8>,
    /// Una línea de salida que no es progreso (la de un hook, un mensaje
    /// del remoto…) en lugar de una etapa (HOOK-02).
    pub output: Option<String>,
}

impl Progress {
    /// Línea de salida en vivo.
    pub fn output(line: impl Into<String>) -> Self {
        Self {
            stage: String::new(),
            percent: None,
            output: Some(line.into()),
        }
    }
}

/// Separa el stderr de git en líneas de progreso y mensajes.
#[derive(Debug, Default)]
pub struct ProgressParser {
    line: Vec<u8>,
    messages: String,
    /// Bytes de `messages` ya entregados por [`Self::take_lines`].
    taken: usize,
}

impl ProgressParser {
    /// Procesa un trozo de stderr y devuelve el progreso que contenga.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Progress> {
        let mut out = Vec::new();
        for &byte in bytes {
            if byte == b'\r' || byte == b'\n' {
                let line = String::from_utf8_lossy(&self.line).into_owned();
                self.line.clear();
                match parse(&line) {
                    Some(progress) => out.push(progress),
                    None if !line.trim().is_empty() => {
                        self.messages.push_str(line.trim_end());
                        self.messages.push('\n');
                    }
                    None => {}
                }
            } else {
                self.line.push(byte);
            }
        }
        out
    }

    /// Líneas de mensajes completas desde la última llamada, para
    /// mostrarlas mientras el comando sigue (HOOK-02).
    pub fn take_lines(&mut self) -> Vec<String> {
        let fresh = &self.messages[self.taken..];
        self.taken = self.messages.len();
        fresh.lines().map(str::to_owned).collect()
    }

    /// Mensajes que no eran progreso (errores, avisos, salida de hooks).
    pub fn finish(mut self) -> String {
        if !self.line.is_empty() {
            let line = String::from_utf8_lossy(&self.line).into_owned();
            if parse(&line).is_none() {
                self.messages.push_str(&line);
            }
        }
        self.messages
    }
}

/// Tipo de operación, para repartir el peso de sus etapas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgressKind {
    /// Fetch y pull: el servidor enumera y comprime, aquí se reciben y se
    /// resuelven los objetos.
    Fetch,
    /// Push: se comprimen y se escriben los objetos.
    Push,
    /// Clonado: lo del fetch y además el checkout de los archivos.
    Clone,
    /// Checkout: solo se actualizan los archivos.
    Checkout,
    /// Cualquier otra: el reparto sale de las etapas vistas.
    Other,
}

impl ProgressKind {
    /// Peso total esperado de las etapas de la operación.
    fn expected(self) -> u32 {
        match self {
            ProgressKind::Fetch => 95,
            ProgressKind::Push => 85,
            ProgressKind::Clone => 120,
            ProgressKind::Checkout => 25,
            ProgressKind::Other => 0,
        }
    }
}

/// Peso de una etapa según su nombre (en inglés o en español; las demás
/// pesan poco).
fn stage_weight(stage: &str) -> u32 {
    let stage = stage.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| stage.contains(w));
    if has(&["receiving", "recibiendo"]) {
        60
    } else if has(&["writing", "escribiendo"]) {
        70
    } else if has(&["updating files", "actualizando archivos", "checking out"]) {
        25
    } else if has(&["resolv", "resolviendo"]) {
        20
    } else if has(&["compress", "comprimiendo"]) {
        10
    } else if has(&["count", "contando"]) {
        3
    } else if has(&["enumerat", "enumerando"]) {
        2
    } else {
        5
    }
}

/// Avance total de una operación con varias etapas, ponderado por lo que
/// suele tardar cada una (SYNC-05). Nunca retrocede.
#[derive(Debug, Clone)]
pub struct OverallProgress {
    expected: u32,
    done: u32,
    current: Option<(String, u32, u8)>,
    last: u8,
}

impl OverallProgress {
    pub fn new(kind: ProgressKind) -> Self {
        Self {
            expected: kind.expected(),
            done: 0,
            current: None,
            last: 0,
        }
    }

    /// Suma el avance de una etapa y devuelve el total en porcentaje.
    pub fn update(&mut self, progress: &Progress) -> u8 {
        let percent = progress.percent.unwrap_or(0).min(100);
        let same = self
            .current
            .as_ref()
            .is_some_and(|(stage, _, _)| *stage == progress.stage);
        if same {
            if let Some((_, _, current)) = &mut self.current {
                *current = (*current).max(percent);
            }
        } else {
            if let Some((_, weight, _)) = self.current.take() {
                self.done += weight;
            }
            self.current = Some((
                progress.stage.clone(),
                stage_weight(&progress.stage),
                percent,
            ));
        }
        let (weight, percent) = self
            .current
            .as_ref()
            .map_or((0, 0), |(_, w, p)| (*w, u32::from(*p)));
        let total = self.expected.max(self.done + weight).max(1);
        let value = (self.done * 100 + weight * percent) / total;
        self.last = self.last.max(u8::try_from(value.min(100)).unwrap_or(100));
        self.last
    }
}

/// `Etapa: NN% (a/b)…` o `Etapa: N` (recuentos sin total).
fn parse(line: &str) -> Option<Progress> {
    let line = line
        .trim()
        .strip_prefix("remote:")
        .map_or(line.trim(), str::trim);
    let (stage, rest) = line.split_once(':')?;
    let rest = rest.trim_start();
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() || stage.is_empty() || stage.len() > 60 {
        return None;
    }
    let after = &rest[digits.len()..];
    let percent = after
        .starts_with('%')
        .then(|| digits.parse::<u8>().ok())
        .flatten();
    // «Counting objects: 12, done.» y similares también son progreso.
    if percent.is_none() && !after.starts_with(',') && !after.is_empty() {
        return None;
    }
    Some(Progress {
        stage: stage.trim().to_owned(),
        percent,
        output: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn git_lfs_progress_is_read() {
        let mut parser = ProgressParser::default();
        let seen = parser.feed(b"Uploading LFS objects:  50% (1/2), 1.0 MB | 500 KB/s\r");
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].percent, Some(50));
    }

    #[test]
    fn splits_progress_from_messages() {
        let mut parser = ProgressParser::default();
        let mut all = parser.feed(b"remote: Enumerating objects: 5, done.\r\n");
        all.extend(
            parser.feed(b"Receiving objects:  40% (2/5)\rReceiving objects: 100% (5/5), done.\n"),
        );
        all.extend(parser.feed(b"From /tmp/remoto\n * [new branch]      main -> origin/main\n"));
        assert_eq!(
            all,
            [
                Progress {
                    stage: "Enumerating objects".into(),
                    percent: None,
                    output: None,
                },
                Progress {
                    stage: "Receiving objects".into(),
                    percent: Some(40),
                    output: None,
                },
                Progress {
                    stage: "Receiving objects".into(),
                    percent: Some(100),
                    output: None,
                },
            ]
        );
        assert_eq!(
            parser.finish(),
            "From /tmp/remoto\n * [new branch]      main -> origin/main\n"
        );
    }

    #[test]
    fn message_lines_are_taken_as_they_arrive() {
        let mut parser = ProgressParser::default();
        parser.feed(b"lint: revisando\nlint: 2 avis");
        assert_eq!(parser.take_lines(), ["lint: revisando"]);
        assert!(parser.take_lines().is_empty());
        parser.feed(b"os\nCounting objects: 50% (1/2)\r");
        assert_eq!(parser.take_lines(), ["lint: 2 avisos"]);
        assert_eq!(parser.finish(), "lint: revisando\nlint: 2 avisos\n");
    }

    #[test]
    fn overall_progress_weights_the_stages() {
        let stage = |stage: &str, percent| Progress {
            stage: stage.into(),
            percent,
            output: None,
        };
        let mut overall = OverallProgress::new(ProgressKind::Fetch);
        assert_eq!(overall.update(&stage("Enumerating objects", None)), 0);
        assert_eq!(overall.update(&stage("Counting objects", Some(100))), 5);
        let receiving = overall.update(&stage("Receiving objects", Some(50)));
        assert_eq!(receiving, 36);
        // Nunca retrocede, aunque una etapa nueva empiece en 0.
        assert!(overall.update(&stage("Resolving deltas", Some(0))) >= receiving);
        // Sin la etapa de comprimir (no siempre aparece) no llega al 100.
        assert_eq!(overall.update(&stage("Resolving deltas", Some(100))), 89);

        let mut checkout = OverallProgress::new(ProgressKind::Checkout);
        assert_eq!(checkout.update(&stage("Updating files", Some(40))), 40);
    }

    #[test]
    fn hook_output_is_not_progress() {
        assert_eq!(parse("error: failed to push some refs"), None);
        assert_eq!(parse("hint: Updates were rejected"), None);
        assert_eq!(
            parse("Recibiendo objetos:  12% (1/8)").unwrap().percent,
            Some(12)
        );
    }
}
