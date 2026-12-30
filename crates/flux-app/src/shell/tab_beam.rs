//! Fio de luz que circula a borda da aba enquanto o agente dela trabalha.

use std::f32::consts::{FRAC_PI_2, PI};
use std::time::Duration;

use gpui_kit::prelude::*;
use gpui_kit::*;

/// Tempo de uma volta completa.
const LAP_MS: u64 = 2400;
/// Fração do contorno ocupada pela cauda.
const TAIL: f32 = 0.38;
/// Trechos da cauda, cada um com a própria opacidade.
const SEGMENTS: usize = 48;
const STROKE: f32 = 1.;

/// Ponto do contorno arredondado na fração `t` da volta, em sentido horário a
/// partir do fim do canto superior esquerdo.
fn point_at(w: f32, h: f32, r: f32, t: f32) -> (f32, f32) {
    let r = r.min(w / 2.).min(h / 2.).max(0.);
    let (straight_w, straight_h, corner) = (w - 2. * r, h - 2. * r, r * FRAC_PI_2);
    let mut s = t.rem_euclid(1.) * 2. * (straight_w + straight_h + 2. * corner);
    let arc = |cx: f32, cy: f32, from: f32, s: f32| {
        let angle = from + if r > 0. { s / r } else { 0. };
        (cx + r * angle.cos(), cy + r * angle.sin())
    };
    if s <= straight_w {
        return (r + s, 0.);
    }
    s -= straight_w;
    if s <= corner {
        return arc(w - r, r, -FRAC_PI_2, s);
    }
    s -= corner;
    if s <= straight_h {
        return (w, r + s);
    }
    s -= straight_h;
    if s <= corner {
        return arc(w - r, h - r, 0., s);
    }
    s -= corner;
    if s <= straight_w {
        return (w - r - s, h);
    }
    s -= straight_w;
    if s <= corner {
        return arc(r, h - r, FRAC_PI_2, s);
    }
    s -= corner;
    if s <= straight_h {
        return (0., h - r - s);
    }
    arc(r, r, PI, s - straight_h)
}

fn comet(head: f32, radius: f32, color: u32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            // Meio pixel para dentro: o traço cai sobre a borda da aba.
            let inset = STROKE / 2.;
            let (w, h) = (
                f32::from(bounds.size.width) - STROKE,
                f32::from(bounds.size.height) - STROKE,
            );
            let at = |t: f32| {
                let (x, y) = point_at(w, h, radius - inset, t);
                bounds.origin + point(px(x + inset), px(y + inset))
            };
            let step = TAIL / SEGMENTS as f32;
            for i in 0..SEGMENTS {
                let start = head - TAIL + step * i as f32;
                let strength = ((i + 1) as f32 / SEGMENTS as f32).powi(2);
                let mut path = PathBuilder::stroke(px(STROKE));
                path.move_to(at(start));
                path.line_to(at(start + step / 2.));
                path.line_to(at(start + step));
                if let Ok(path) = path.build() {
                    window.paint_path(path, rgba((color << 8) | (strength * 255.) as u32));
                }
            }
        },
    )
    .size_full()
}

/// Camada sobre a aba (que precisa ser `relative`). Sem movimento reduzido a luz
/// circula; com ele fica só o contorno fraco.
pub(crate) fn tab_beam(id: SharedString, radius: f32, color: u32, still: bool) -> AnyElement {
    let ring = div()
        .debug_selector({
            let id = id.clone();
            move || id.to_string()
        })
        .absolute()
        .inset_0()
        .rounded(px(radius))
        .border_1()
        .border_color(rgba((color << 8) | 0x2e));
    if still {
        return ring.into_any_element();
    }
    // A borda ocupa 1px: a tela do cometa volta a cobrir a aba inteira.
    ring.with_animation(
        id,
        Animation::new(Duration::from_millis(LAP_MS))
            .repeat()
            .with_max_fps(60.),
        move |ring, delta| {
            ring.child(
                div()
                    .absolute()
                    .top(px(-STROKE))
                    .left(px(-STROKE))
                    .right(px(-STROKE))
                    .bottom(px(-STROKE))
                    .child(comet(delta, radius, color)),
            )
        },
    )
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::point_at;

    #[core::prelude::v1::test]
    fn light_stays_on_the_border_and_closes_the_lap() {
        let (w, h, r) = (200., 30., 7.);
        let mut previous = point_at(w, h, r, 0.);
        for i in 1..=1000 {
            let (x, y) = point_at(w, h, r, i as f32 / 1000.);
            assert!((-0.01..=w + 0.01).contains(&x) && (-0.01..=h + 0.01).contains(&y));
            // Sem saltos entre retas e cantos.
            assert!((x - previous.0).hypot(y - previous.1) < 0.6);
            previous = (x, y);
        }
        assert_eq!(point_at(w, h, r, 1.), point_at(w, h, r, 0.));
        assert_eq!(point_at(w, h, r, -0.25), point_at(w, h, r, 0.75));
    }
}
