//! Co-autores de un commit: trailers `Co-authored-by: Nombre <correo>`.
//!
//! La caja de commit guarda los co-autores aparte del mensaje; al
//! commitear se añaden como trailers al final y, al enmendar, se separan
//! del mensaje para volver al campo.

/// Persona con nombre y correo (autor o co-autor).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Person {
    pub name: String,
    pub email: String,
}

impl Person {
    pub fn new(name: impl Into<String>, email: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            email: email.into(),
        }
    }

    /// Lee `Nombre <correo>`. El nombre es obligatorio y el correo debe
    /// tener una arroba.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let open = text.rfind('<')?;
        let close = text.rfind('>')?;
        if open > close || close != text.len() - 1 {
            return None;
        }
        let name = text[..open].trim();
        let email = text[open + 1..close].trim();
        let valid = !name.is_empty()
            && email.contains('@')
            && !email.chars().any(|c| c.is_whitespace() || c == '<');
        valid.then(|| Self::new(name, email))
    }

    /// Cuenta automática: un bot del proveedor (`nombre[bot]`, los de
    /// proyecto de GitLab) o una dirección que no es de nadie
    /// (`noreply@…`).
    pub fn is_bot(&self) -> bool {
        is_bot(&self.name, &self.email)
    }

    /// Mismo correo, sin distinguir mayúsculas.
    pub fn same_email(&self, other: &Person) -> bool {
        self.email.eq_ignore_ascii_case(&other.email)
    }
}

/// Como [`Person::is_bot`], con el nombre y el correo sueltos.
pub fn is_bot(name: &str, email: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    let local = email
        .split_once('@')
        .map_or(email, |(local, _)| local)
        .to_ascii_lowercase();
    let gitlab = ["project_", "group_"]
        .iter()
        .any(|prefix| local.starts_with(prefix))
        && local.contains("_bot");
    name.ends_with("[bot]")
        || local.ends_with("[bot]")
        || gitlab
        || matches!(local.as_str(), "noreply" | "no-reply")
}

impl std::fmt::Display for Person {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} <{}>", self.name, self.email)
    }
}

const CO_AUTHOR_KEY: &str = "co-authored-by";

fn is_co_author_line(line: &str) -> bool {
    line.split_once(':')
        .is_some_and(|(key, _)| key.trim().eq_ignore_ascii_case(CO_AUTHOR_KEY))
}

/// Una línea de trailer (`Clave: valor`, clave sin espacios).
fn is_trailer_line(line: &str) -> bool {
    line.split_once(':').is_some_and(|(key, value)| {
        !key.is_empty()
            && !value.trim().is_empty()
            && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    })
}

/// Separa los co-autores del mensaje: devuelve el mensaje sin las líneas
/// `Co-authored-by` del último párrafo y las personas que declaraban (en
/// orden y sin repetir correos). Las líneas mal formadas se quedan en el
/// mensaje.
pub fn take_co_authors(message: &str) -> (String, Vec<Person>) {
    let trimmed = message.trim_end();
    let last_paragraph = trimmed.rfind("\n\n").map_or(0, |ix| ix + 2);
    let (head, tail) = trimmed.split_at(last_paragraph);
    // Solo el bloque final de trailers: un `Co-authored-by` en medio del
    // cuerpo es texto.
    if !tail.lines().all(is_trailer_line) {
        return (trimmed.to_owned(), Vec::new());
    }
    let mut people: Vec<Person> = Vec::new();
    let mut kept = Vec::new();
    for line in tail.lines() {
        let person = is_co_author_line(line)
            .then(|| line.split_once(':').and_then(|(_, v)| Person::parse(v)))
            .flatten();
        match person {
            Some(person) => {
                if !people.iter().any(|p| p.same_email(&person)) {
                    people.push(person);
                }
            }
            None => kept.push(line),
        }
    }
    let mut out = head.trim_end().to_owned();
    if !kept.is_empty() {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(&kept.join("\n"));
    }
    (out, people)
}

/// Añade los co-autores como trailers al final del mensaje. Si el mensaje
/// ya acaba en un bloque de trailers (`Signed-off-by`…), se suman a él.
pub fn with_co_authors(message: &str, people: &[Person]) -> String {
    let message = message.trim_end();
    if people.is_empty() {
        return message.to_owned();
    }
    let mut out = message.to_owned();
    let last_paragraph = message.rfind("\n\n").map(|ix| &message[ix + 2..]);
    let in_trailers = last_paragraph.is_some_and(|p| p.lines().all(is_trailer_line));
    if !out.is_empty() {
        out.push_str(if in_trailers { "\n" } else { "\n\n" });
    }
    let lines: Vec<String> = people
        .iter()
        .map(|p| format!("Co-authored-by: {p}"))
        .collect();
    out.push_str(&lines.join("\n"));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn people_are_parsed_from_name_and_email() {
        assert_eq!(
            Person::parse(" Luis Pérez <luis@example.com> "),
            Some(Person::new("Luis Pérez", "luis@example.com"))
        );
        assert_eq!(Person::parse("<luis@example.com>"), None);
        assert_eq!(Person::parse("Luis <sin-arroba>"), None);
        assert_eq!(Person::parse("Luis <a@b.c> sobra"), None);
        assert_eq!(Person::parse("Luis"), None);
        assert_eq!(
            Person::new("Eva", "eva@x.y").to_string(),
            "Eva <eva@x.y>".to_owned()
        );
    }

    #[test]
    fn bots_are_told_apart_from_people() {
        for (name, email) in [
            (
                "dependabot[bot]",
                "49699333+dependabot[bot]@users.noreply.github.com",
            ),
            (
                "Actualizador",
                "project_12_bot_3f@noreply.gitlab.example.com",
            ),
            ("Asistente", "noreply@example.com"),
        ] {
            assert!(is_bot(name, email), "{name}");
        }
        for (name, email) in [
            ("Ana", "123+ana@users.noreply.github.com"),
            ("Bot Martínez", "bot@example.com"),
            ("Luis", "project_manager@example.com"),
        ] {
            assert!(!is_bot(name, email), "{name}");
        }
    }

    #[test]
    fn co_authors_are_appended_as_trailers() {
        let people = [
            Person::new("Luis", "luis@example.com"),
            Person::new("Eva", "eva@x.y"),
        ];
        assert_eq!(
            with_co_authors("Arregla\n\nCuerpo\n", &people),
            "Arregla\n\nCuerpo\n\nCo-authored-by: Luis <luis@example.com>\nCo-authored-by: Eva <eva@x.y>"
        );
        assert_eq!(
            with_co_authors("Arregla", &people[..1]),
            "Arregla\n\nCo-authored-by: Luis <luis@example.com>"
        );
        // Se suman al bloque de trailers que ya hay.
        assert_eq!(
            with_co_authors("Arregla\n\nSigned-off-by: Ana <ana@x.y>", &people[1..]),
            "Arregla\n\nSigned-off-by: Ana <ana@x.y>\nCo-authored-by: Eva <eva@x.y>"
        );
        assert_eq!(with_co_authors("Arregla\n", &[]), "Arregla");
    }

    #[test]
    fn co_authors_are_taken_back_from_the_message() {
        let (message, people) = take_co_authors(
            "Arregla\n\nCuerpo\n\nSigned-off-by: Ana <ana@x.y>\nCo-authored-by: Luis <luis@example.com>\nco-authored-by: Eva <eva@x.y>\nCo-authored-by: LUIS <Luis@Example.com>\n",
        );
        assert_eq!(message, "Arregla\n\nCuerpo\n\nSigned-off-by: Ana <ana@x.y>");
        assert_eq!(
            people,
            vec![
                Person::new("Luis", "luis@example.com"),
                Person::new("Eva", "eva@x.y")
            ]
        );

        // Solo trailers de co-autores: el párrafo desaparece.
        let (message, people) =
            take_co_authors("Arregla\n\nCuerpo\n\nCo-authored-by: Luis <luis@example.com>");
        assert_eq!(message, "Arregla\n\nCuerpo");
        assert_eq!(people.len(), 1);

        // Un `Co-authored-by` dentro de un párrafo de texto no es trailer.
        let text = "Arregla\n\nComo dijo Luis:\nCo-authored-by: Luis <luis@example.com>";
        assert_eq!(take_co_authors(text), (text.to_owned(), Vec::new()));
    }

    #[test]
    fn round_trip_keeps_the_message() {
        let people = vec![Person::new("Luis", "luis@example.com")];
        let message = "Arregla\n\nCuerpo largo.";
        let full = with_co_authors(message, &people);
        assert_eq!(take_co_authors(&full), (message.to_owned(), people));
    }
}
