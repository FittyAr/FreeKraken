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
}

/// Separa el stderr de git en líneas de progreso y mensajes.
#[derive(Debug, Default)]
pub struct ProgressParser {
    line: Vec<u8>,
    messages: String,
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
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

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
                    percent: None
                },
                Progress {
                    stage: "Receiving objects".into(),
                    percent: Some(40)
                },
                Progress {
                    stage: "Receiving objects".into(),
                    percent: Some(100)
                },
            ]
        );
        assert_eq!(
            parser.finish(),
            "From /tmp/remoto\n * [new branch]      main -> origin/main\n"
        );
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
