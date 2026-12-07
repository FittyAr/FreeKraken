//! Línea de comando de un agente de código (AGENT-02).

use std::path::Path;

/// Programa y argumentos para lanzar un agente en la carpeta `path` con la
/// tarea `task`.
///
/// La línea se parte en palabras como lo haría un shell y después se
/// sustituyen `{path}` y `{task}` dentro de cada palabra: la tarea llega
/// como un solo argumento aunque tenga espacios o comillas, y no pasa por
/// ningún shell. `None` si la línea está vacía o tiene comillas sin cerrar.
pub fn agent_command(line: &str, path: &Path, task: &str) -> Option<Vec<String>> {
    let path = path.display().to_string();
    let words: Vec<String> = shell_words::split(line.trim())
        .ok()?
        .into_iter()
        .map(|word| word.replace("{path}", &path).replace("{task}", task))
        .collect();
    (!words.is_empty()).then_some(words)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn substitutes_the_path_and_the_task_inside_words() {
        let path = Path::new("/src/app tarea");
        assert_eq!(
            agent_command(
                "agente --prompt {task} --dir={path}",
                path,
                "Arregla \"el\" login; rm -rf /"
            )
            .unwrap(),
            [
                "agente",
                "--prompt",
                "Arregla \"el\" login; rm -rf /",
                "--dir=/src/app tarea"
            ]
        );
        assert_eq!(
            agent_command("'mi agente' \"{task}\"", path, "a b").unwrap(),
            ["mi agente", "a b"]
        );
        assert_eq!(agent_command("solo", path, "x").unwrap(), ["solo"]);
        assert_eq!(agent_command("   ", path, "x"), None);
        assert_eq!(agent_command("agente 'sin cerrar", path, "x"), None);
    }
}
