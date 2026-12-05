//! Cada botón que solo muestra un icono necesita un nombre para los lectores
//! de pantalla: `.hint(...)` (tooltip y nombre) o `.accessibility_label(...)`.

#![allow(clippy::unwrap_used)]

use std::path::Path;

/// Expresión que empieza en `start` (hasta la coma, el punto y coma o el
/// paréntesis que la cierran).
fn expression(src: &str, start: usize) -> &str {
    let mut depth = 0i32;
    for (offset, c) in src[start..].char_indices() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
                depth -= 1;
                if depth < 0 {
                    return &src[start..start + offset];
                }
            }
            ';' | ',' if depth == 0 => return &src[start..start + offset],
            _ => {}
        }
    }
    &src[start..]
}

fn rust_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n != "target") {
                rust_files(&path, out);
            }
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn icon_only_buttons_have_an_accessible_name() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    rust_files(&crates, &mut files);
    assert!(files.len() > 50, "no se encontraron los fuentes");
    let mut missing = Vec::new();
    for file in files {
        let src = std::fs::read_to_string(&file).unwrap();
        for (start, _) in src.match_indices("Button::new(") {
            let chain = expression(&src, start);
            let named = chain.contains(".label(")
                || chain.contains(".hint(")
                || chain.contains(".accessibility_label(");
            if chain.contains(".icon(") && !named {
                let line = src[..start].lines().count();
                missing.push(format!("{}:{line}", file.display()));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "botones con solo un icono y sin nombre accesible:\n{}",
        missing.join("\n")
    );
}
