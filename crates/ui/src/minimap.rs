//! Minimapa vertical: una franja estrecha que representa una lista larga
//! entera (filas del grafo o líneas de un diff), con marcas de color en las
//! filas que interesan y, si se conoce, la parte visible. Un clic (o
//! arrastrar) salta a la fila que hay debajo del cursor.
//!
//! Se usa en el grafo (GRAPH-21) y en el diff (DIFF-06). Las cuentas están
//! separadas del pintado para poder probarlas sin ventana.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{
    App, Bounds, Hsla, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    Pixels, Styled as _, Window, canvas, div, fill, point, px, size,
};

/// Ancho por defecto de la franja.
pub const MINIMAP_WIDTH: f32 = 12.0;
/// Alto mínimo de una marca, para que una sola fila se vea.
const MIN_MARK: f32 = 2.0;
/// Alto mínimo del rectángulo de la parte visible.
const MIN_VIEWPORT: f32 = 8.0;

/// Una fila marcada.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MinimapMark {
    pub row: usize,
    pub color: Hsla,
    /// Ocupa todo el ancho (por ejemplo, la selección); si no, la mitad.
    pub strong: bool,
}

/// Franja vertical (y y alto en píxeles) de cada marca, agrupando las que
/// caen en el mismo píxel: en un historial de millones de filas se pintan
/// como mucho tantas marcas como píxeles tiene la franja.
pub fn mark_spans(
    marks: &[MinimapMark],
    total: usize,
    height: f32,
) -> Vec<(f32, f32, MinimapMark)> {
    if total == 0 || height <= 0.0 {
        return Vec::new();
    }
    #[allow(clippy::cast_precision_loss, reason = "posición aproximada en píxeles")]
    let row_height = height / total as f32;
    let mark_height = row_height.max(MIN_MARK);
    let mut spans: Vec<(f32, f32, MinimapMark)> = Vec::with_capacity(marks.len().min(4096));
    // Las fuertes se pintan después para quedar encima.
    let ordered = marks
        .iter()
        .filter(|m| !m.strong)
        .chain(marks.iter().filter(|m| m.strong));
    let mut last_pixel = None;
    for mark in ordered {
        if mark.row >= total {
            continue;
        }
        #[allow(clippy::cast_precision_loss, reason = "posición aproximada en píxeles")]
        let y = (mark.row as f32 * row_height).max(0.0);
        #[allow(
            clippy::cast_possible_truncation,
            reason = "y está acotado por el alto"
        )]
        let pixel = (y.floor() as i64, mark.strong);
        // La marca de las últimas filas no se sale por abajo.
        let y = y.min(height - mark_height).max(0.0);
        if last_pixel == Some(pixel) {
            continue;
        }
        last_pixel = Some(pixel);
        spans.push((y, mark_height, *mark));
    }
    spans
}

/// Rectángulo (y, alto) de la parte visible, `visible` en filas.
pub fn viewport_span(visible: &Range<f32>, total: usize, height: f32) -> Option<(f32, f32)> {
    if total == 0 || height <= 0.0 || visible.end <= visible.start {
        return None;
    }
    #[allow(clippy::cast_precision_loss, reason = "posición aproximada en píxeles")]
    let total = total as f32;
    let top = (visible.start / total * height).clamp(0.0, height);
    let bottom = (visible.end / total * height).clamp(0.0, height);
    let span = (bottom - top).max(MIN_VIEWPORT).min(height);
    Some((top.min(height - span), span))
}

/// Si la parte visible es la lista entera: entonces no hay nada que ubicar,
/// y las marcas de tan pocas filas serían bloques enormes.
pub fn shows_all(visible: &Range<f32>, total: usize) -> bool {
    #[allow(clippy::cast_precision_loss, reason = "número de filas")]
    let total = total as f32;
    visible.start < 0.5 && visible.end >= total
}

/// Fila bajo la posición `y` de una franja de alto `height`.
pub fn row_at(y: f32, total: usize, height: f32) -> usize {
    if total == 0 || height <= 0.0 {
        return 0;
    }
    let fraction = (y / height).clamp(0.0, 1.0);
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "fracción entre 0 y 1 de un número de filas"
    )]
    let row = (fraction * total as f32) as usize;
    row.min(total - 1)
}

/// Crea la franja. `on_jump` recibe la fila bajo el cursor al hacer clic o
/// arrastrar.
pub fn minimap(
    id: impl Into<gpui_kit::ElementId>,
    total: usize,
    marks: Arc<Vec<MinimapMark>>,
    visible: Option<Range<f32>>,
    colors: MinimapColors,
    on_jump: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    minimap_live(id, total, marks, move || visible.clone(), colors, on_jump)
}

/// Como [`minimap`], pero la parte visible se pregunta al pintar la franja,
/// no al construirla: sirve cuando la lista que representa sabe qué filas
/// pinta solo durante el mismo cuadro (el diff, cuyo desplazamiento no se
/// ve desde fuera).
pub fn minimap_live(
    id: impl Into<gpui_kit::ElementId>,
    total: usize,
    marks: Arc<Vec<MinimapMark>>,
    visible: impl Fn() -> Option<Range<f32>> + 'static,
    colors: MinimapColors,
    on_jump: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let bounds: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::default();
    let paint_bounds = bounds.clone();
    let on_jump = Rc::new(on_jump);
    let jump = move |y: Pixels,
                     window: &mut Window,
                     cx: &mut App,
                     bounds: &Rc<Cell<Option<Bounds<Pixels>>>>| {
        if let Some(b) = bounds.get() {
            let row = row_at(f32::from(y - b.top()), total, f32::from(b.size.height));
            on_jump(row, window, cx);
        }
    };
    let jump = Rc::new(jump);
    let down_jump = jump.clone();
    let down_bounds = bounds.clone();
    let move_bounds = bounds;
    div()
        .id(id)
        .w(px(MINIMAP_WIDTH))
        .h_full()
        .flex_shrink_0()
        .bg(colors.background)
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            down_jump(event.position.y, window, cx, &down_bounds);
        })
        .on_mouse_move(move |event, window, cx| {
            if event.pressed_button == Some(MouseButton::Left) {
                jump(event.position.y, window, cx, &move_bounds);
            }
        })
        .child(
            canvas(
                |_, _, _| {},
                move |b, (), window, _| {
                    paint_bounds.set(Some(b));
                    let height = f32::from(b.size.height);
                    let width = b.size.width;
                    let visible = visible();
                    if visible.as_ref().is_some_and(|v| shows_all(v, total)) {
                        return;
                    }
                    if let Some((y, h)) = visible.and_then(|v| viewport_span(&v, total, height)) {
                        window.paint_quad(fill(
                            Bounds::new(point(b.left(), b.top() + px(y)), size(width, px(h))),
                            colors.viewport,
                        ));
                    }
                    for (y, h, mark) in mark_spans(&marks, total, height) {
                        let (x, w) = if mark.strong {
                            (b.left(), width)
                        } else {
                            (b.left() + width / 4.0, width / 2.0)
                        };
                        window.paint_quad(fill(
                            Bounds::new(point(x, b.top() + px(y)), size(w, px(h))),
                            mark.color,
                        ));
                    }
                },
            )
            .size_full(),
        )
}

/// Colores de fondo y de la parte visible.
#[derive(Debug, Clone, Copy)]
pub struct MinimapColors {
    pub background: Hsla,
    pub viewport: Hsla,
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{black, white};

    fn mark(row: usize, strong: bool) -> MinimapMark {
        MinimapMark {
            row,
            color: if strong { white() } else { black() },
            strong,
        }
    }

    #[test]
    fn a_list_that_fits_needs_no_minimap() {
        assert!(shows_all(&(0.0..30.0), 4));
        assert!(shows_all(&(0.0..4.0), 4));
        assert!(!shows_all(&(0.0..30.0), 31));
        assert!(!shows_all(&(1.0..31.0), 31));
    }

    #[test]
    fn marks_scale_and_merge_per_pixel() {
        // 1000 filas en 100 px: diez filas por píxel.
        let marks: Vec<_> = (0..1000).map(|r| mark(r, false)).collect();
        let spans = mark_spans(&marks, 1000, 100.0);
        assert_eq!(spans.len(), 100);
        assert!(
            spans
                .iter()
                .all(|(_, h, _)| (*h - MIN_MARK).abs() < f32::EPSILON)
        );

        // Pocas filas: cada marca mide una fila y la última no se sale.
        let spans = mark_spans(&[mark(0, false), mark(9, true)], 10, 100.0);
        assert_eq!(spans.len(), 2);
        assert!((spans[1].0 - 90.0).abs() < 1e-3);
        assert!((spans[1].1 - 10.0).abs() < 1e-3);
        assert!(spans[1].2.strong, "las fuertes van al final, encima");

        assert!(mark_spans(&[mark(5, false)], 0, 100.0).is_empty());
        assert!(mark_spans(&[mark(50, false)], 10, 100.0).is_empty());
    }

    #[test]
    fn viewport_and_jump() {
        let (y, h) = viewport_span(&(100.0..150.0), 1000, 200.0).unwrap();
        assert!((y - 20.0).abs() < 1e-3 && (h - 10.0).abs() < 1e-3);
        // Alto mínimo, sin salirse por abajo.
        let (y, h) = viewport_span(&(999.0..1000.0), 1000, 200.0).unwrap();
        assert!((h - MIN_VIEWPORT).abs() < 1e-3 && (y + h - 200.0).abs() < 1e-3);
        assert_eq!(viewport_span(&(0.0..0.0), 10, 100.0), None);

        assert_eq!(row_at(0.0, 1000, 200.0), 0);
        assert_eq!(row_at(100.0, 1000, 200.0), 500);
        assert_eq!(row_at(500.0, 1000, 200.0), 999);
        assert_eq!(row_at(-5.0, 1000, 200.0), 0);
        assert_eq!(row_at(10.0, 0, 200.0), 0);
    }
}
