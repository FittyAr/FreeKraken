//! Paleta de carriles del grafo (ver docs/UI.md §5).

use gpui_kit::{Hsla, rgb};

/// Los colores que el layout del grafo reparte entre carriles.
pub const LANE_COUNT: usize = freekraken_graph::LANE_COLORS as usize;

#[allow(clippy::unreadable_literal, reason = "colores hexadecimales RGB")]
const DARK: [u32; LANE_COUNT] = [
    0x4FB3FF, 0xA78BFA, 0xF472B6, 0xFB923C, 0xFACC15, 0x4ADE80, 0x2DD4BF, 0x60A5FA, 0xF87171,
    0xE879F9,
];

#[allow(clippy::unreadable_literal, reason = "colores hexadecimales RGB")]
const LIGHT: [u32; LANE_COUNT] = [
    0x0B73C9, 0x6D4AE0, 0xC2256F, 0xC25A0C, 0xA37F00, 0x178A45, 0x0E8A7C, 0x2A5FC1, 0xC42B2B,
    0xA21CAF,
];

/// Color del carril `index` (cíclico).
pub fn lane_color(index: usize, dark: bool) -> Hsla {
    let table = if dark { &DARK } else { &LIGHT };
    rgb(table[index % LANE_COUNT]).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lanes_cycle_and_are_distinct() {
        assert_eq!(lane_color(0, true), lane_color(LANE_COUNT, true));
        for (i, a) in DARK.iter().enumerate() {
            assert!(
                !DARK[i + 1..].contains(a),
                "color repetido en el carril {i}"
            );
        }
        assert_ne!(lane_color(3, true), lane_color(3, false));
    }
}
