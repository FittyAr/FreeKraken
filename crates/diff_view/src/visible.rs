//! Filas del diff que se ven, para pintar la zona visible en el minimapa
//! (DIFF-06).
//!
//! El componente de diff de gpui-kit no expone su desplazamiento. Por eso,
//! con el minimapa abierto, cada línea lleva en el margen una «sonda»: una
//! marca vacía cuyo pintado anota la fila. La lista solo pinta las filas que
//! se ven, y el minimapa se pinta después en el mismo cuadro, así que lee lo
//! anotado en él. Si en un cuadro la lista no vuelve a pintar filas, se
//! conserva lo del anterior.

use std::cell::Cell;
use std::ops::Range;

/// Filas anotadas en el cuadro en curso y las últimas mostradas.
#[derive(Debug, Default)]
pub(crate) struct VisibleRows {
    painting: Cell<Option<(usize, usize)>>,
    shown: Cell<Option<(usize, usize)>>,
}

impl VisibleRows {
    /// La lista pinta la fila `row` del minimapa.
    pub(crate) fn record(&self, row: usize) {
        let span = match self.painting.get() {
            Some((first, last)) => (first.min(row), last.max(row)),
            None => (row, row),
        };
        self.painting.set(Some(span));
    }

    /// Al pintar el minimapa: las filas anotadas en este cuadro (o las del
    /// último que pintó alguna), como rango de filas.
    pub(crate) fn take(&self) -> Option<Range<f32>> {
        if let Some(span) = self.painting.take() {
            self.shown.set(Some(span));
        }
        #[allow(clippy::cast_precision_loss, reason = "posición aproximada")]
        self.shown
            .get()
            .map(|(first, last)| first as f32..(last + 1) as f32)
    }

    /// Otro archivo: lo anotado ya no vale.
    pub(crate) fn reset(&self) {
        self.painting.set(None);
        self.shown.set(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn the_painted_rows_become_the_visible_span() {
        let rows = VisibleRows::default();
        assert_eq!(rows.take(), None);
        for row in [12, 10, 11, 30] {
            rows.record(row);
        }
        assert_eq!(rows.take(), Some(10.0..31.0));
        // Un cuadro sin filas pintadas conserva lo anterior.
        assert_eq!(rows.take(), Some(10.0..31.0));
        rows.record(40);
        rows.record(41);
        assert_eq!(rows.take(), Some(40.0..42.0));
        rows.reset();
        assert_eq!(rows.take(), None);
    }
}
