//! Colores de la terminal: los 16 ANSI, el cubo de 256 y los del tema.

use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};
use gpui::{Hsla, Rgba};

/// Los 16 colores ANSI (oscuros y claros) para fondo oscuro.
const ANSI_DARK: [Rgb; 16] = [
    Rgb {
        r: 0x1d,
        g: 0x1f,
        b: 0x21,
    },
    Rgb {
        r: 0xcc,
        g: 0x66,
        b: 0x66,
    },
    Rgb {
        r: 0xb5,
        g: 0xbd,
        b: 0x68,
    },
    Rgb {
        r: 0xf0,
        g: 0xc6,
        b: 0x74,
    },
    Rgb {
        r: 0x81,
        g: 0xa2,
        b: 0xbe,
    },
    Rgb {
        r: 0xb2,
        g: 0x94,
        b: 0xbb,
    },
    Rgb {
        r: 0x8a,
        g: 0xbe,
        b: 0xb7,
    },
    Rgb {
        r: 0xc5,
        g: 0xc8,
        b: 0xc6,
    },
    Rgb {
        r: 0x66,
        g: 0x66,
        b: 0x66,
    },
    Rgb {
        r: 0xd5,
        g: 0x4e,
        b: 0x53,
    },
    Rgb {
        r: 0xb9,
        g: 0xca,
        b: 0x4a,
    },
    Rgb {
        r: 0xe7,
        g: 0xc5,
        b: 0x47,
    },
    Rgb {
        r: 0x7a,
        g: 0xa6,
        b: 0xda,
    },
    Rgb {
        r: 0xc3,
        g: 0x97,
        b: 0xd8,
    },
    Rgb {
        r: 0x70,
        g: 0xc0,
        b: 0xb1,
    },
    Rgb {
        r: 0xea,
        g: 0xea,
        b: 0xea,
    },
];

/// Los mismos, más oscuros para fondo claro.
const ANSI_LIGHT: [Rgb; 16] = [
    Rgb {
        r: 0x00,
        g: 0x00,
        b: 0x00,
    },
    Rgb {
        r: 0xc8,
        g: 0x28,
        b: 0x29,
    },
    Rgb {
        r: 0x3e,
        g: 0x99,
        b: 0x9f,
    },
    Rgb {
        r: 0x9e,
        g: 0x6a,
        b: 0x03,
    },
    Rgb {
        r: 0x42,
        g: 0x71,
        b: 0xae,
    },
    Rgb {
        r: 0x89,
        g: 0x59,
        b: 0xa8,
    },
    Rgb {
        r: 0x3e,
        g: 0x99,
        b: 0x9f,
    },
    Rgb {
        r: 0x8e,
        g: 0x90,
        b: 0x8c,
    },
    Rgb {
        r: 0x4d,
        g: 0x4d,
        b: 0x4c,
    },
    Rgb {
        r: 0xc8,
        g: 0x28,
        b: 0x29,
    },
    Rgb {
        r: 0x71,
        g: 0x8c,
        b: 0x00,
    },
    Rgb {
        r: 0xea,
        g: 0xb7,
        b: 0x00,
    },
    Rgb {
        r: 0x42,
        g: 0x71,
        b: 0xae,
    },
    Rgb {
        r: 0x89,
        g: 0x59,
        b: 0xa8,
    },
    Rgb {
        r: 0x3e,
        g: 0x99,
        b: 0x9f,
    },
    Rgb {
        r: 0x1d,
        g: 0x1f,
        b: 0x21,
    },
];

/// Color de la paleta de 256 de xterm.
pub fn indexed(index: u8, dark: bool) -> Rgb {
    match index {
        0..=15 => {
            if dark {
                ANSI_DARK[usize::from(index)]
            } else {
                ANSI_LIGHT[usize::from(index)]
            }
        }
        16..=231 => {
            let i = index - 16;
            let level = |v: u8| if v == 0 { 0 } else { v * 40 + 55 };
            Rgb {
                r: level(i / 36),
                g: level((i / 6) % 6),
                b: level(i % 6),
            }
        }
        232..=255 => {
            let v = (index - 232) * 10 + 8;
            Rgb { r: v, g: v, b: v }
        }
    }
}

pub fn to_hsla(rgb: Rgb) -> Hsla {
    Rgba {
        r: f32::from(rgb.r) / 255.0,
        g: f32::from(rgb.g) / 255.0,
        b: f32::from(rgb.b) / 255.0,
        a: 1.0,
    }
    .into()
}

/// Colores base que vienen del tema de la app.
#[derive(Debug, Clone, Copy)]
pub struct Base {
    pub foreground: Hsla,
    pub background: Hsla,
    pub cursor: Hsla,
    /// Fondo del texto seleccionado.
    pub selection: Hsla,
    pub dark: bool,
}

/// Color final de una celda (con los cambios que haya pedido el programa).
pub fn resolve(color: Color, overrides: &Colors, base: Base) -> Hsla {
    match color {
        Color::Spec(rgb) => to_hsla(rgb),
        Color::Indexed(i) => {
            overrides[usize::from(i)].map_or_else(|| to_hsla(indexed(i, base.dark)), to_hsla)
        }
        Color::Named(named) => {
            if let Some(rgb) = overrides[named as usize] {
                return to_hsla(rgb);
            }
            match named {
                NamedColor::Foreground | NamedColor::BrightForeground => base.foreground,
                NamedColor::Background => base.background,
                NamedColor::Cursor => base.cursor,
                NamedColor::DimForeground => base.foreground.opacity(0.7),
                other => {
                    let n = other as usize;
                    if n < 16 {
                        to_hsla(indexed(u8::try_from(n).unwrap_or(7), base.dark))
                    } else {
                        // Dim*: el color normal atenuado.
                        let normal = n.saturating_sub(NamedColor::DimBlack as usize);
                        to_hsla(indexed(u8::try_from(normal % 8).unwrap_or(7), base.dark))
                            .opacity(0.7)
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_has_cube_and_grays() {
        assert_eq!(indexed(16, true), Rgb { r: 0, g: 0, b: 0 });
        assert_eq!(
            indexed(231, true),
            Rgb {
                r: 255,
                g: 255,
                b: 255
            }
        );
        assert_eq!(indexed(196, true), Rgb { r: 255, g: 0, b: 0 });
        assert_eq!(indexed(232, true), Rgb { r: 8, g: 8, b: 8 });
        assert_ne!(indexed(1, true), indexed(1, false));
    }
}
