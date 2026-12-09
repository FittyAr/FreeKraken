//! Búsqueda en el historial con operadores (GRAPH-15, GRAPH-21).
//!
//! Una búsqueda es una lista de términos separados por espacios; todos tienen
//! que cumplirse a la vez. Los valores con espacios van entre comillas
//! (`author:"Ana López"`, `"arregla el login"`). Operadores:
//!
//! - texto libre: el resumen, el autor (nombre o correo) o el SHA (por prefijo);
//! - `author:valor`: nombre o correo del autor. Varios `author:` (y `@me`) se
//!   combinan con «o»: un commit tiene un solo autor;
//! - `@me`: commits del usuario (`user.email` de la configuración de git);
//! - `message:valor`: el mensaje completo, no solo el resumen;
//! - `file:valor`: algún archivo cambiado contiene `valor` en su ruta;
//! - `after:AAAA-MM-DD` y `before:AAAA-MM-DD`: fecha del autor desde ese día
//!   (incluido) o antes de ese día (excluido), en la zona horaria local;
//! - `is:merge`: solo merges (`-is:merge` o `is:!merge`, ninguno).
//!
//! Un operador con un valor que no se entiende (una fecha mal escrita) no
//! filtra nada y queda en [`CommitQuery::invalid`] para avisar.
//!
//! `message:` y `file:` necesitan leer los objetos del repo: son los términos
//! «profundos» ([`DeepQuery`]) que resuelve [`crate::RepoReader::search_commits`].

use jiff::civil::Date;
use jiff::tz::TimeZone;

use crate::CommitInfo;

/// Búsqueda ya analizada. Los textos van en minúsculas.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommitQuery {
    /// Palabras o frases libres.
    pub text: Vec<String>,
    /// Valores de `author:`.
    pub authors: Vec<String>,
    /// La búsqueda incluye `@me`.
    pub me: bool,
    /// Desde este instante (segundos Unix, incluido).
    pub after: Option<i64>,
    /// Antes de este instante (segundos Unix, excluido).
    pub before: Option<i64>,
    /// `Some(true)` solo merges; `Some(false)`, ningún merge.
    pub merges: Option<bool>,
    /// Términos que hay que buscar en los objetos del repo.
    pub deep: DeepQuery,
    /// Términos con un valor que no se entiende, tal como se escribieron.
    pub invalid: Vec<String>,
}

/// Parte de la búsqueda que necesita leer el mensaje completo o los
/// archivos cambiados de cada commit.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct DeepQuery {
    /// Valores de `message:` (todos tienen que aparecer en el mensaje).
    pub messages: Vec<String>,
    /// Valores de `file:` (cada uno, en la ruta de algún archivo cambiado).
    pub files: Vec<String>,
}

impl DeepQuery {
    pub fn is_empty(&self) -> bool {
        self.messages.is_empty() && self.files.is_empty()
    }

    /// ¿El mensaje completo cumple los `message:`? `message` en cualquier caja.
    pub fn message_matches(&self, message: &str) -> bool {
        if self.messages.is_empty() {
            return true;
        }
        let message = message.to_lowercase();
        self.messages.iter().all(|m| message.contains(m.as_str()))
    }

    /// ¿Los archivos cambiados cumplen los `file:`?
    pub fn files_match<S: AsRef<str>>(&self, paths: &[S]) -> bool {
        self.files.iter().all(|needle| {
            paths
                .iter()
                .any(|p| p.as_ref().to_lowercase().contains(needle.as_str()))
        })
    }
}

impl CommitQuery {
    /// Analiza `input` con las fechas en la zona horaria `tz`.
    pub fn parse(input: &str, tz: &TimeZone) -> Self {
        let mut query = Self::default();
        for token in tokenize(input) {
            query.add(&token, tz);
        }
        query
    }

    /// Analiza `input` con la zona horaria del sistema.
    pub fn parse_local(input: &str) -> Self {
        Self::parse(input, &TimeZone::system())
    }

    fn add(&mut self, token: &Token, tz: &TimeZone) {
        let Token { raw, key, value } = token;
        let value = value.trim().to_lowercase();
        match key.as_deref().map(str::to_lowercase).as_deref() {
            None if value == "@me" && !token.quoted() => self.me = true,
            None => {
                if !value.is_empty() {
                    self.text.push(value);
                }
            }
            Some("author") if !value.is_empty() => self.authors.push(value),
            Some("message" | "msg") if !value.is_empty() => self.deep.messages.push(value),
            Some("file" | "path") if !value.is_empty() => self.deep.files.push(value),
            Some("after" | "since") => match day_start(&value, tz) {
                Some(t) => self.after = Some(self.after.map_or(t, |a| a.max(t))),
                None => self.invalid.push(raw.clone()),
            },
            Some("before" | "until") => match day_start(&value, tz) {
                Some(t) => self.before = Some(self.before.map_or(t, |b| b.min(t))),
                None => self.invalid.push(raw.clone()),
            },
            Some("is") if value == "merge" => self.merges = Some(true),
            Some("is") if value == "!merge" => self.merges = Some(false),
            Some("-is") if value == "merge" => self.merges = Some(false),
            // Un operador desconocido (o vacío) se busca como texto, por si
            // el usuario buscaba de verdad «foo:bar».
            Some(_) => self.text.push(raw.trim().to_lowercase()),
        }
    }

    /// ¿La búsqueda está vacía (todo coincide)?
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
            && self.authors.is_empty()
            && !self.me
            && self.after.is_none()
            && self.before.is_none()
            && self.merges.is_none()
            && self.deep.is_empty()
    }

    /// ¿Solo hay texto libre? (los stashes solo se buscan por texto).
    pub fn is_text_only(&self) -> bool {
        Self {
            text: Vec::new(),
            invalid: Vec::new(),
            ..self.clone()
        }
        .is_empty()
    }

    /// ¿El commit cumple los términos que no necesitan el repo? Con `@me`,
    /// `me` es el correo del usuario (sin él, `@me` no coincide con nada).
    /// Los términos profundos se comprueban aparte; aquí, `message:` solo se
    /// adelanta mirando el resumen si eso ya basta.
    pub fn matches_shallow(&self, commit: &CommitInfo, me: Option<&str>) -> bool {
        let summary = commit.summary.to_lowercase();
        let name = commit.author.name.to_lowercase();
        let email = commit.author.email.to_lowercase();
        let sha = commit.oid.to_string();
        let text_ok = self.text.iter().all(|t| {
            summary.contains(t.as_str())
                || name.contains(t.as_str())
                || email.contains(t.as_str())
                || sha.starts_with(t.as_str())
        });
        if !text_ok {
            return false;
        }
        if !self.authors.is_empty() || self.me {
            let by_author = self
                .authors
                .iter()
                .any(|a| name.contains(a.as_str()) || email.contains(a.as_str()));
            let by_me = self.me && me.is_some_and(|me| email == me.trim().to_lowercase());
            if !by_author && !by_me {
                return false;
            }
        }
        let time = commit.author.time;
        self.after.is_none_or(|after| time >= after)
            && self.before.is_none_or(|before| time < before)
            && self.merges.is_none_or(|merge| commit.is_merge() == merge)
    }

    /// ¿Un texto (mensaje de stash) cumple el texto libre? Si la búsqueda
    /// tiene operadores, ningún stash coincide.
    pub fn matches_text(&self, message: &str, sha: &str) -> bool {
        if !self.is_text_only() {
            return false;
        }
        let message = message.to_lowercase();
        self.text
            .iter()
            .all(|t| message.contains(t.as_str()) || sha.starts_with(t.as_str()))
    }
}

/// Principio del día `AAAA-MM-DD` (o `AAAA-MM`, o `AAAA`) en `tz`.
fn day_start(value: &str, tz: &TimeZone) -> Option<i64> {
    let parts: Vec<&str> = value.split('-').collect();
    let number = |s: &str| s.parse::<i16>().ok();
    let (year, month, day) = match parts.as_slice() {
        [y] => (number(y)?, 1, 1),
        [y, m] => (number(y)?, i8::try_from(number(m)?).ok()?, 1),
        [y, m, d] => (
            number(y)?,
            i8::try_from(number(m)?).ok()?,
            i8::try_from(number(d)?).ok()?,
        ),
        _ => return None,
    };
    if !(1000..=9999).contains(&year) {
        return None;
    }
    let date = Date::new(year, month, day).ok()?;
    let start = tz
        .to_timestamp(date.to_datetime(jiff::civil::Time::midnight()))
        .ok()?;
    Some(start.as_second())
}

/// Un término: `clave:valor` o solo un valor.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Token {
    /// El término tal como se escribió (para avisar si no se entiende).
    raw: String,
    key: Option<String>,
    value: String,
}

impl Token {
    fn quoted(&self) -> bool {
        self.raw.starts_with('"')
    }
}

/// Separa por espacios respetando lo que va entre comillas `"`, también tras `clave:`.
fn tokenize(input: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut chars = input.chars().peekable();
    loop {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        if chars.peek().is_none() {
            break;
        }
        let mut raw = String::new();
        let mut current = String::new();
        let mut key = None;
        let mut in_quotes = false;
        while let Some(&c) = chars.peek() {
            if c.is_whitespace() && !in_quotes {
                break;
            }
            chars.next();
            raw.push(c);
            match c {
                '"' => in_quotes = !in_quotes,
                ':' if !in_quotes && key.is_none() && is_key(&current) => {
                    key = Some(std::mem::take(&mut current));
                }
                _ => current.push(c),
            }
        }
        tokens.push(Token {
            raw,
            key,
            value: current,
        });
    }
    tokens
}

/// Una clave de operador: letras y, como mucho, un `-` delante.
fn is_key(s: &str) -> bool {
    let s = s.strip_prefix('-').unwrap_or(s);
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphabetic())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Oid, Signature};
    use pretty_assertions::assert_eq;

    fn utc(input: &str) -> CommitQuery {
        CommitQuery::parse(input, &TimeZone::UTC)
    }

    fn commit(summary: &str, author: &str, time: i64, parents: usize) -> CommitInfo {
        let sig = Signature {
            name: author.into(),
            email: format!("{}@example.com", author.to_lowercase()),
            time,
            offset: 0,
        };
        CommitInfo {
            oid: Oid::from_bytes(&[0xab; 20]).unwrap(),
            parents: (0..parents)
                .map(|n| Oid::from_bytes(&[u8::try_from(n).unwrap(); 20]).unwrap())
                .collect(),
            author: sig.clone(),
            committer: sig,
            summary: summary.into(),
            co_authors: Vec::new(),
        }
    }

    #[test]
    fn parses_operators_and_free_text() {
        let q =
            utc(r#"login author:"Ana López" message:fix file:src/ is:merge @me "dos palabras""#);
        assert_eq!(q.text, vec!["login", "dos palabras"]);
        assert_eq!(q.authors, vec!["ana lópez"]);
        assert!(q.me);
        assert_eq!(q.merges, Some(true));
        assert_eq!(q.deep.messages, vec!["fix"]);
        assert_eq!(q.deep.files, vec!["src/"]);
        assert!(q.invalid.is_empty());
        assert!(!q.is_text_only());
        assert!(utc("  hola  ").is_text_only());
        assert!(utc("").is_empty());
    }

    #[test]
    fn dates_are_day_bounds() {
        let q = utc("after:2024-01-02 before:2024-02");
        assert_eq!(q.after, Some(1_704_153_600));
        assert_eq!(q.before, Some(1_706_745_600));
        let bad = utc("after:ayer before:2024-13-01");
        assert_eq!(bad.after, None);
        assert_eq!(bad.invalid, vec!["after:ayer", "before:2024-13-01"]);
        // La zona horaria cuenta: medianoche en UTC-3 son las 3:00 UTC.
        let tz = TimeZone::fixed(jiff::tz::offset(-3));
        assert_eq!(
            CommitQuery::parse("after:2024-01-02", &tz).after,
            Some(1_704_153_600 + 3 * 3600)
        );
    }

    #[test]
    fn unknown_keys_are_text() {
        let q = utc("foo:bar http://x");
        assert_eq!(q.text, vec!["foo:bar", "http://x"]);
        assert_eq!(utc("-is:merge").merges, Some(false));
        assert_eq!(utc("is:!merge").merges, Some(false));
    }

    #[test]
    fn shallow_matching_combines_terms() {
        let ana = commit("Arregla el login", "Ana", 1_704_200_000, 1);
        let merge = commit("Merge branch 'x'", "Luis", 1_704_100_000, 2);

        assert!(utc("login ana").matches_shallow(&ana, None));
        assert!(!utc("login luis").matches_shallow(&ana, None));
        assert!(utc("abab").matches_shallow(&ana, None));
        assert!(utc("author:ana author:luis").matches_shallow(&merge, None));
        assert!(utc("is:merge").matches_shallow(&merge, None));
        assert!(!utc("is:merge").matches_shallow(&ana, None));
        assert!(utc("after:2024-01-02").matches_shallow(&ana, None));
        assert!(!utc("after:2024-01-02").matches_shallow(&merge, None));
        assert!(utc("before:2024-01-02").matches_shallow(&merge, None));

        assert!(utc("@me").matches_shallow(&ana, Some("ANA@example.com")));
        assert!(!utc("@me").matches_shallow(&merge, Some("ana@example.com")));
        assert!(!utc("@me").matches_shallow(&ana, None));
        // `@me` entre comillas es texto.
        assert!(!utc(r#""@me""#).me);
    }

    #[test]
    fn deep_terms() {
        let q = utc("message:Overflow file:LIB.rs file:docs");
        assert!(q.deep.message_matches("Fix\n\nAvoid an overflow"));
        assert!(!q.deep.message_matches("Fix"));
        assert!(q.deep.files_match(&["src/lib.rs", "docs/a.md"]));
        assert!(!q.deep.files_match(&["src/lib.rs"]));
        assert!(DeepQuery::default().files_match::<&str>(&[]));
    }

    #[test]
    fn stashes_match_only_text() {
        assert!(utc("wip").matches_text("WIP on main", "abc"));
        assert!(utc("ab").matches_text("otro", "abc"));
        assert!(!utc("wip is:merge").matches_text("WIP on main", "abc"));
    }
}
