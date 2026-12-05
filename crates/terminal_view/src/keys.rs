//! Teclas de GPUI a los bytes que espera un programa en la terminal.

use gpui::Keystroke;

/// Bytes para `keystroke`, o `None` si la terminal no la usa (y debe
/// seguir hacia los atajos de la app). `app_cursor` es el modo de cursor de
/// aplicación (`DECCKM`), que cambia las flechas.
pub fn to_bytes(keystroke: &Keystroke, app_cursor: bool) -> Option<Vec<u8>> {
    let m = &keystroke.modifiers;
    // ⌘ en macOS y Ctrl+Mayús en el resto quedan para la app.
    if m.platform || (m.control && m.shift) {
        return None;
    }
    let arrow = |code: u8| {
        let modifier = modifier_code(m.shift, m.alt, m.control);
        Some(match (modifier, app_cursor) {
            (Some(n), _) => format!("\x1b[1;{n}{}", code as char).into_bytes(),
            (None, true) => vec![0x1b, b'O', code],
            (None, false) => vec![0x1b, b'[', code],
        })
    };
    let tilde = |n: u8| {
        let modifier = modifier_code(m.shift, m.alt, m.control);
        Some(match modifier {
            Some(md) => format!("\x1b[{n};{md}~").into_bytes(),
            None => format!("\x1b[{n}~").into_bytes(),
        })
    };
    let plain = match keystroke.key.as_str() {
        "enter" => Some(if m.alt {
            b"\x1b\r".to_vec()
        } else {
            b"\r".to_vec()
        }),
        "backspace" => Some(if m.alt {
            b"\x1b\x7f".to_vec()
        } else if m.control {
            vec![0x08]
        } else {
            vec![0x7f]
        }),
        "tab" if m.shift => Some(b"\x1b[Z".to_vec()),
        "tab" => Some(b"\t".to_vec()),
        "escape" => Some(vec![0x1b]),
        "up" => arrow(b'A'),
        "down" => arrow(b'B'),
        "right" => arrow(b'C'),
        "left" => arrow(b'D'),
        "home" => arrow(b'H'),
        "end" => arrow(b'F'),
        "insert" => tilde(2),
        "delete" => tilde(3),
        "pageup" => tilde(5),
        "pagedown" => tilde(6),
        "f1" => Some(b"\x1bOP".to_vec()),
        "f2" => Some(b"\x1bOQ".to_vec()),
        "f3" => Some(b"\x1bOR".to_vec()),
        "f4" => Some(b"\x1bOS".to_vec()),
        "f5" => tilde(15),
        "f6" => tilde(17),
        "f7" => tilde(18),
        "f8" => tilde(19),
        "f9" => tilde(20),
        "f10" => tilde(21),
        "f11" => tilde(23),
        "f12" => tilde(24),
        _ => None,
    };
    if plain.is_some() {
        return plain;
    }
    if m.control {
        let key = keystroke.key.as_bytes();
        let byte = match key {
            [c @ b'a'..=b'z'] => Some(c - b'a' + 1),
            [b'@' | b' '] => Some(0),
            [b'['] => Some(0x1b),
            [b'\\'] => Some(0x1c),
            [b']'] => Some(0x1d),
            [b'^'] => Some(0x1e),
            [b'_' | b'-'] => Some(0x1f),
            _ => None,
        }?;
        return Some(if m.alt { vec![0x1b, byte] } else { vec![byte] });
    }
    let text = keystroke
        .key_char
        .clone()
        .or_else(|| (keystroke.key == "space").then(|| " ".to_owned()))?;
    let mut bytes = Vec::with_capacity(text.len() + 1);
    if m.alt {
        bytes.push(0x1b);
    }
    bytes.extend_from_slice(text.as_bytes());
    Some(bytes)
}

/// Parámetro de modificadores de xterm (`1 + mayús + 2·alt + 4·ctrl`).
fn modifier_code(shift: bool, alt: bool, control: bool) -> Option<u8> {
    let n = u8::from(shift) + 2 * u8::from(alt) + 4 * u8::from(control);
    (n > 0).then_some(n + 1)
}

/// Texto pegado, con los marcadores del modo de pegado entre corchetes.
pub fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    // Sin los marcadores de fin que vengan dentro, para que no se escapen.
    let clean = text.replace("\x1b[201~", "");
    if bracketed {
        format!("\x1b[200~{clean}\x1b[201~").into_bytes()
    } else {
        clean.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn key(text: &'static str) -> Keystroke {
        let mut k = Keystroke::parse(text).unwrap();
        if k.key_char.is_none() && k.key.chars().count() == 1 && !k.modifiers.control {
            k.key_char = Some(k.key.clone());
        }
        k
    }

    #[test]
    fn text_and_control_keys() {
        assert_eq!(to_bytes(&key("a"), false), Some(b"a".to_vec()));
        assert_eq!(to_bytes(&key("ctrl-c"), false), Some(vec![3]));
        assert_eq!(to_bytes(&key("ctrl-w"), false), Some(vec![0x17]));
        assert_eq!(to_bytes(&key("alt-b"), false), Some(b"\x1bb".to_vec()));
        assert_eq!(to_bytes(&key("enter"), false), Some(b"\r".to_vec()));
        assert_eq!(to_bytes(&key("backspace"), false), Some(vec![0x7f]));
        assert_eq!(to_bytes(&key("space"), false), Some(b" ".to_vec()));
    }

    #[test]
    fn arrows_follow_the_cursor_mode_and_modifiers() {
        assert_eq!(to_bytes(&key("up"), false), Some(b"\x1b[A".to_vec()));
        assert_eq!(to_bytes(&key("up"), true), Some(b"\x1bOA".to_vec()));
        assert_eq!(
            to_bytes(&key("ctrl-left"), false),
            Some(b"\x1b[1;5D".to_vec())
        );
        assert_eq!(to_bytes(&key("delete"), false), Some(b"\x1b[3~".to_vec()));
        assert_eq!(to_bytes(&key("shift-tab"), false), Some(b"\x1b[Z".to_vec()));
    }

    #[test]
    fn app_shortcuts_are_not_consumed() {
        assert_eq!(to_bytes(&key("ctrl-shift-c"), false), None);
        assert_eq!(to_bytes(&key("cmd-k"), false), None);
    }

    #[test]
    fn pasted_text_is_bracketed_and_sanitized() {
        assert_eq!(
            paste_bytes("ls\n", true),
            b"\x1b[200~ls\n\x1b[201~".to_vec()
        );
        assert_eq!(
            paste_bytes("a\x1b[201~b", true),
            b"\x1b[200~ab\x1b[201~".to_vec()
        );
        assert_eq!(paste_bytes("a\nb", false), b"a\rb".to_vec());
    }
}
