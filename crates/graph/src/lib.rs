//! Layout de carriles del grafo de commits.
//!
//! Recibe los commits en orden topológico (hijos antes que padres) y calcula,
//! fila a fila, en qué carril va cada nodo y qué líneas atraviesan la fila.
//! Es incremental: [`GraphLayout::push`] procesa un commit cada vez, así que la
//! UI puede pintar las primeras páginas mientras se cargan las siguientes.
//!
//! Reglas:
//! - Un carril conserva su color mientras sigue la cadena de primeros padres.
//! - [`GraphLayout::push_hinted`] admite un color sugerido por commit (la UI
//!   lo deriva del nombre de la rama de cada punta, así una rama no cambia de
//!   color al recargar). Un commit con sugerencia se pinta de ese color y lo
//!   pasa a su primer padre; un carril nuevo hacia un padre con sugerencia la
//!   usa. Si otro carril abierto ya tiene ese color (módulo
//!   [`LANE_COLORS`]), se toma el siguiente que no esté en uso; sin
//!   sugerencia, igual, a partir del siguiente de la secuencia.
//! - Si varios hijos esperan al mismo padre, sus carriles convergen en él.
//! - Un padre que ya tiene carril reutiliza ese carril (no se duplican líneas),
//!   salvo el primer padre cuando ese carril está a la derecha: entonces la
//!   cadena de primeros padres conserva su columna y el otro carril converge
//!   en el padre.
//! - Los carriles nuevos ocupan el primer hueco libre; los huecos finales se
//!   recortan, así que los carriles existentes nunca se desplazan de columna.

use std::fmt::Write as _;

/// Colores de la paleta de carriles de la UI. Con sugerencias de color, dos
/// carriles abiertos a la vez no comparten color mientras quede alguno libre.
pub const LANE_COLORS: u32 = 10;

/// Commit de entrada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node<Id> {
    pub id: Id,
    pub parents: Vec<Id>,
}

/// Segmento de línea dentro de una fila.
///
/// `top` es el carril donde la línea entra por el borde superior y `bottom`
/// donde sale por el inferior; `None` significa el centro del nodo de la fila.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Edge {
    pub top: Option<u16>,
    pub bottom: Option<u16>,
    /// Índice de color (sin acotar; la UI aplica el módulo de su paleta).
    pub color: u32,
}

impl Edge {
    pub fn is_pass_through(&self) -> bool {
        self.top.is_some() && self.bottom.is_some()
    }
}

/// Resultado del layout para un commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Carril del nodo.
    pub lane: u16,
    pub color: u32,
    pub edges: Vec<Edge>,
    /// Número de carriles que ocupa la fila (para el ancho de la columna).
    pub width: u16,
    pub is_merge: bool,
}

#[derive(Debug, Clone, Copy)]
struct Lane<Id> {
    expect: Id,
    color: u32,
}

/// Estado incremental del layout.
#[derive(Debug, Clone)]
pub struct GraphLayout<Id> {
    lanes: Vec<Option<Lane<Id>>>,
    next_color: u32,
    /// El carril 0 pertenece a la rama fijada y nunca cede su primer padre.
    pinned: bool,
    /// El carril 0 está reservado pero la punta fijada aún no apareció: no se
    /// pinta ninguna línea en él.
    pinned_waiting: bool,
}

impl<Id: Copy + Eq> Default for GraphLayout<Id> {
    fn default() -> Self {
        Self::new()
    }
}

impl<Id: Copy + Eq> GraphLayout<Id> {
    pub fn new() -> Self {
        Self {
            lanes: Vec::new(),
            next_color: 0,
            pinned: false,
            pinned_waiting: false,
        }
    }

    /// Layout con el carril 0 reservado para la cadena de primeros padres de
    /// `tip` (rama fijada a la izquierda).
    pub fn with_pinned(tip: Id) -> Self {
        Self::with_pinned_color(tip, 0)
    }

    /// Como [`GraphLayout::with_pinned`], con el color del carril 0.
    pub fn with_pinned_color(tip: Id, color: u32) -> Self {
        Self {
            lanes: vec![Some(Lane { expect: tip, color })],
            next_color: 1,
            pinned: true,
            pinned_waiting: true,
        }
    }

    /// Carriles ocupados tras la última fila.
    pub fn active_width(&self) -> usize {
        self.lanes.len()
    }

    fn new_color(&mut self, hint: Option<u32>, avoid: bool) -> u32 {
        if let Some(color) = hint {
            return if avoid {
                self.unused_color(color)
            } else {
                color
            };
        }
        let color = self.next_color;
        self.next_color = self.next_color.wrapping_add(1);
        if avoid {
            self.unused_color(color)
        } else {
            color
        }
    }

    /// `color` (en la paleta) o, si ya lo usa un carril abierto, el
    /// siguiente libre. Con todos en uso, `color`.
    fn unused_color(&self, color: u32) -> u32 {
        let start = color % LANE_COLORS;
        let used = |c: u32| {
            self.lanes
                .iter()
                .flatten()
                .any(|lane| lane.color % LANE_COLORS == c)
        };
        (0..LANE_COLORS)
            .map(|step| (start + step) % LANE_COLORS)
            .find(|&c| !used(c))
            .unwrap_or(start)
    }

    fn free_slot(&mut self) -> usize {
        if let Some(i) = self.lanes.iter().position(Option::is_none) {
            i
        } else {
            self.lanes.push(None);
            self.lanes.len() - 1
        }
    }

    fn lane_expecting(&self, id: Id) -> Option<usize> {
        let skip = usize::from(self.pinned_waiting);
        self.lanes
            .iter()
            .skip(skip)
            .position(|l| l.is_some_and(|l| l.expect == id))
            .map(|i| i + skip)
    }

    /// Procesa el siguiente commit y devuelve su fila.
    pub fn push(&mut self, node: &Node<Id>) -> Row {
        self.push_inner(node, &|_| None, false)
    }

    /// Como [`GraphLayout::push`], pero el commit toma el color que `hint`
    /// sugiere para él (y lo pasa a su primer padre), y un carril nuevo hacia
    /// otro padre, el que sugiere para ese padre.
    pub fn push_hinted(&mut self, node: &Node<Id>, hint: impl Fn(Id) -> Option<u32>) -> Row {
        self.push_inner(node, &hint, true)
    }

    fn push_inner(
        &mut self,
        node: &Node<Id>,
        hint: &dyn Fn(Id) -> Option<u32>,
        avoid: bool,
    ) -> Row {
        let width_before = self.lanes.len();
        let mut edges = Vec::with_capacity(width_before + node.parents.len());

        // Carriles que esperaban este commit y líneas que solo pasan.
        let mut node_lane = None;
        let mut color = None;
        let waiting = self.pinned_waiting;
        for (i, slot) in self.lanes.iter_mut().enumerate() {
            let Some(lane) = *slot else { continue };
            let reserved = waiting && i == 0;
            let i = lane_index(i);
            if lane.expect == node.id {
                if reserved {
                    self.pinned_waiting = false;
                } else {
                    edges.push(Edge {
                        top: Some(i),
                        bottom: None,
                        color: lane.color,
                    });
                }
                if node_lane.is_none() {
                    node_lane = Some(usize::from(i));
                    color = Some(lane.color);
                }
                *slot = None;
            } else if !reserved {
                edges.push(Edge {
                    top: Some(i),
                    bottom: Some(i),
                    color: lane.color,
                });
            }
        }

        // Punta de rama: nadie lo esperaba.
        let node_lane = match node_lane {
            Some(lane) => lane,
            None => self.free_slot(),
        };
        let color = match (hint(node.id), color) {
            (Some(c), _) => self.new_color(Some(c), avoid),
            (None, Some(c)) => c,
            (None, None) => self.new_color(None, avoid),
        };

        for (n, parent) in node.parents.iter().enumerate() {
            let keep_pinned = self.pinned && n == 0 && node_lane == 0;
            // El primer padre sigue en el carril del hijo si el que ya lo
            // espera está más a la derecha: ese converge al llegar al padre y
            // la cadena de primeros padres no cambia de columna.
            let keep_first = n == 0 && self.lane_expecting(*parent).is_some_and(|j| j > node_lane);
            if let Some(j) = self
                .lane_expecting(*parent)
                .filter(|_| !keep_pinned && !keep_first)
            {
                // El padre ya tiene carril: la línea converge en él.
                let lane_color = self.lanes[j].map_or(color, |l| l.color);
                edges.push(Edge {
                    top: None,
                    bottom: Some(lane_index(j)),
                    color: if n == 0 { color } else { lane_color },
                });
                continue;
            }
            let (slot, lane_color) =
                if n == 0 && self.lanes.get(node_lane).is_none_or(Option::is_none) {
                    if node_lane >= self.lanes.len() {
                        self.lanes.resize(node_lane + 1, None);
                    }
                    (node_lane, color)
                } else {
                    let slot = self.free_slot();
                    (slot, self.new_color(hint(*parent), avoid))
                };
            self.lanes[slot] = Some(Lane {
                expect: *parent,
                color: lane_color,
            });
            edges.push(Edge {
                top: None,
                bottom: Some(lane_index(slot)),
                color: lane_color,
            });
        }

        while self.lanes.last().is_some_and(Option::is_none) {
            self.lanes.pop();
        }

        let width = width_before.max(self.lanes.len()).max(node_lane + 1);
        Row {
            lane: lane_index(node_lane),
            color,
            edges,
            width: lane_index(width),
            is_merge: node.parents.len() > 1,
        }
    }
}

fn lane_index(i: usize) -> u16 {
    u16::try_from(i).unwrap_or(u16::MAX)
}

/// Calcula el layout completo de una lista de commits.
pub fn layout<Id: Copy + Eq>(nodes: &[Node<Id>]) -> Vec<Row> {
    let mut graph = GraphLayout::new();
    nodes.iter().map(|n| graph.push(n)).collect()
}

/// Representación textual compacta de las filas, para snapshots y depuración.
///
/// Cada fila muestra los carriles (`*` nodo, `M` merge, `|` línea que pasa) y,
/// a la derecha, las líneas que entran al nodo (`in`) y las que salen (`out`).
pub fn render_ascii<Id>(rows: &[Row], labels: &[Id]) -> String
where
    Id: std::fmt::Display,
{
    let width = rows.iter().map(|r| usize::from(r.width)).max().unwrap_or(0);
    let mut out = String::new();
    for (row, label) in rows.iter().zip(labels) {
        let mut cells = vec![' '; width];
        for e in row.edges.iter().filter(|e| e.is_pass_through()) {
            if let Some(t) = e.top {
                cells[usize::from(t)] = '|';
            }
        }
        cells[usize::from(row.lane)] = if row.is_merge { 'M' } else { '*' };
        let lanes: String = cells.into_iter().collect();
        let list = |f: fn(&Edge) -> Option<u16>| {
            let mut v: Vec<u16> = row
                .edges
                .iter()
                .filter(|e| !e.is_pass_through())
                .filter_map(f)
                .collect();
            v.sort_unstable();
            v.dedup();
            v.iter().map(u16::to_string).collect::<Vec<_>>().join(",")
        };
        let _ = writeln!(
            out,
            "{lanes}  {label}  in[{}] out[{}]",
            list(|e| e.top),
            list(|e| e.bottom)
        );
    }
    out
}

#[cfg(test)]
mod tests;
