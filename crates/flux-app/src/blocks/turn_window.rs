//! Monta só os turnos próximos da área visível: cada quadro da janela refaz a
//! conversa inteira, e o custo crescia com o número de turnos.

use std::{cell::RefCell, rc::Rc};

use gpui_kit::{Pixels, px};

/// Alturas medidas dos turnos, guardadas entre quadros.
#[derive(Default)]
pub struct Heights {
    width: Pixels,
    style: u64,
    turns: Vec<(u32, Pixels)>,
}

pub type SharedHeights = Rc<RefCell<Heights>>;

/// Como montar um turno neste quadro.
#[derive(Debug, PartialEq)]
pub enum Slot {
    /// Visível, ou ainda sem medida.
    Build,
    /// Perto da área visível: montado sem encolher abaixo da altura conhecida,
    /// porque o markdown pode levar um quadro para reaparecer.
    Near(Pixels),
    /// Longe: só ocupa o espaço.
    Skip(Pixels),
}

/// Recuo superior da lista, acima do primeiro turno.
const TOP: f32 = 16.;

impl Heights {
    /// `view_top` é `None` quando a conversa acompanha o final.
    pub fn plan(
        &mut self,
        style: u64,
        numbers: &[u32],
        view_top: Option<Pixels>,
        view_height: Pixels,
    ) -> Vec<Slot> {
        if self.style != style {
            self.style = style;
            self.turns.clear();
        }
        let known: Vec<Option<Pixels>> = numbers
            .iter()
            .enumerate()
            .map(|(at, number)| {
                self.turns
                    .get(at)
                    .filter(|(n, _)| n == number)
                    .map(|(_, h)| *h)
            })
            .collect();
        let total = known.iter().flatten().fold(px(TOP), |total, h| total + *h);
        let top = view_top.unwrap_or(total - view_height);
        let bottom = top + view_height;
        // Uma tela de folga de cada lado cobre a rolagem até o próximo quadro.
        let (near_top, near_bottom) = (top - view_height, bottom + view_height);
        let mut y = px(TOP);
        known
            .into_iter()
            .map(|height| {
                let Some(height) = height else {
                    return Slot::Build;
                };
                let (start, end) = (y, y + height);
                y = end;
                if view_height <= px(0.) || (end >= top && start <= bottom) {
                    Slot::Build
                } else if end >= near_top && start <= near_bottom {
                    Slot::Near(height)
                } else {
                    Slot::Skip(height)
                }
            })
            .collect()
    }

    /// Guarda o que foi desenhado. Uma nova largura invalida as medidas, mas
    /// durante o arraste elas valem como aproximação para não refazer tudo.
    pub fn record(&mut self, width: Pixels, turns: Vec<(u32, Pixels)>, dragging: bool) {
        if !dragging && self.width != width {
            let first = self.width == px(0.);
            self.width = width;
            if !first {
                self.turns.clear();
                return;
            }
        }
        self.turns = turns;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measured(count: u32) -> (Heights, Vec<u32>) {
        let numbers: Vec<u32> = (1..=count).collect();
        let mut heights = Heights::default();
        heights.record(
            px(600.),
            numbers.iter().map(|n| (*n, px(100.))).collect(),
            false,
        );
        (heights, numbers)
    }

    #[test]
    fn only_turns_near_the_end_are_built_when_following() {
        let (mut heights, numbers) = measured(20);
        let plan = heights.plan(0, &numbers, None, px(200.));
        assert_eq!(plan[0], Slot::Skip(px(100.)));
        assert_eq!(plan[17], Slot::Build);
        assert_eq!(plan[19], Slot::Build);
        assert_eq!(plan[16], Slot::Near(px(100.)));
    }

    #[test]
    fn scrolling_up_builds_the_turns_in_view() {
        let (mut heights, numbers) = measured(20);
        let plan = heights.plan(0, &numbers, Some(px(0.)), px(200.));
        assert_eq!(plan[0], Slot::Build);
        assert_eq!(plan[19], Slot::Skip(px(100.)));
    }

    #[test]
    fn new_turns_width_and_style_are_measured_again() {
        let (mut heights, mut numbers) = measured(20);
        numbers.push(21);
        assert_eq!(heights.plan(0, &numbers, None, px(200.))[20], Slot::Build);
        let drawn = vec![(1, px(100.))];
        heights.record(px(500.), drawn.clone(), true);
        assert_eq!(heights.turns, drawn);
        heights.record(px(500.), drawn, false);
        assert!(heights.turns.is_empty());
        let (mut heights, numbers) = measured(3);
        assert_eq!(heights.plan(1, &numbers, None, px(10.))[0], Slot::Build);
    }
}
