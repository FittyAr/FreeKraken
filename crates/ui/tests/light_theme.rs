//! El tema claro no usa blanco puro y mantiene el texto legible (contraste
//! WCAG: 7:1 el texto normal, 4.5:1 el atenuado).

#![allow(clippy::unwrap_used)]

fn rgb(hex: &str) -> [f64; 3] {
    let hex = hex.trim_start_matches('#');
    let channel = |i: usize| f64::from(u8::from_str_radix(&hex[i..i + 2], 16).unwrap()) / 255.0;
    [channel(0), channel(2), channel(4)]
}

fn luminance(hex: &str) -> f64 {
    let linear = |c: f64| {
        if c <= 0.039_28 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let [r, g, b] = rgb(hex).map(linear);
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn contrast(a: &str, b: &str) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

#[test]
fn light_theme_is_soft_and_readable() {
    let file: serde_json::Value =
        serde_json::from_str(include_str!("../themes/light.json")).unwrap();
    let colors = &file["themes"][0]["colors"];
    let color = |key: &str| colors[key].as_str().unwrap().to_owned();

    // Ninguna superficie grande es blanco puro.
    for key in [
        "background",
        "list.background",
        "popover.background",
        "sidebar.background",
        "title_bar.background",
        "tab.active.background",
    ] {
        assert!(luminance(&color(key)) < 0.9, "{key} es demasiado blanco");
    }
    for (text, surface, min) in [
        ("foreground", "background", 7.0),
        ("foreground", "sidebar.background", 7.0),
        ("foreground", "title_bar.background", 7.0),
        ("popover.foreground", "popover.background", 7.0),
        ("muted.foreground", "background", 4.5),
        ("muted.foreground", "muted.background", 4.5),
        ("tab.foreground", "tab_bar.background", 4.5),
        ("primary.foreground", "primary.background", 7.0),
    ] {
        let ratio = contrast(&color(text), &color(surface));
        assert!(ratio >= min, "{text} sobre {surface}: {ratio:.2} < {min}");
    }
}
