//! Personagem vetorial Flux animado em GPUI nativo (exceção contínua aprovada no mockup v24).
//! Isolado em `Entity<MascotView>` com timer limitado (~20 FPS), sem chamar `request_animation_frame()`
//! no `Shell`. Pausa imediatamente quando inativo, invisível, coberto por modal, desmontado ou em
//! movimento reduzido.

use std::{
    f32::consts::TAU,
    time::{Duration, Instant},
};

use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{motion::CONTINUOUS_ANIM_MS, theme::Theme};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MascotMood {
    #[default]
    Idle,
    Thinking,
    Speaking,
    Attention,
    Done,
    Error,
}

impl MascotMood {
    pub fn label(self) -> &'static str {
        match self {
            Self::Idle => "Ocioso",
            Self::Thinking => "Pensando",
            Self::Speaking => "Falando",
            Self::Attention => "Atenção",
            Self::Done => "Concluído",
            Self::Error => "Erro",
        }
    }

    pub fn chevron_color(self, theme: Theme) -> u32 {
        match self {
            Self::Idle | Self::Thinking | Self::Speaking => theme.acc,
            Self::Attention => theme.warn,
            Self::Done => theme.ok,
            Self::Error => theme.bad,
        }
    }
}

/// Deriva a expressão do personagem estritamente de estados reais:
/// `Error > Attention > Speaking > Thinking > Done > Idle`.
pub fn derive_assistant_mood(
    has_error: bool,
    has_attention: bool,
    thread_working: bool,
    streaming_text_active: bool,
    has_completed_run: bool,
) -> MascotMood {
    if has_error {
        MascotMood::Error
    } else if has_attention {
        MascotMood::Attention
    } else if thread_working && streaming_text_active {
        MascotMood::Speaking
    } else if thread_working {
        MascotMood::Thinking
    } else if has_completed_run {
        MascotMood::Done
    } else {
        MascotMood::Idle
    }
}

/// Parâmetros instantâneos da animação facial e da cabeça.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MascotFrame {
    pub head_dy: f32,
    pub head_rot_deg: f32,
    pub ear_l_deg: f32,
    pub ear_r_deg: f32,
    pub eye_dx: f32,
    pub eye_dy: f32,
    pub blink_scale: f32,
    pub talk_open: f32,
}

impl MascotFrame {
    pub fn static_for(mood: MascotMood) -> Self {
        let (eye_dx, eye_dy) = if mood == MascotMood::Thinking {
            (1.2, -2.2)
        } else {
            (0.0, 0.0)
        };
        let talk_open = if mood == MascotMood::Attention {
            1.0
        } else {
            0.0
        };
        Self {
            head_dy: 0.0,
            head_rot_deg: 0.0,
            ear_l_deg: 0.0,
            ear_r_deg: 0.0,
            eye_dx,
            eye_dy,
            blink_scale: 1.0,
            talk_open,
        }
    }

    /// Calcula a pose para `t` segundos, reproduzindo os ciclos suaves do mockup v24.
    pub fn sample(t: f32, mood: MascotMood, animate: bool) -> Self {
        if !animate {
            return Self::static_for(mood);
        }
        let t = t.max(0.0);

        // Respiração (4.2s) ou aceno leve ao falar (1.25s).
        let (head_dy, head_rot_deg) = if mood == MascotMood::Speaking {
            let p = (t / 1.25).fract();
            let s = (p * TAU).sin();
            (-0.7 + s * -1.3, s * -1.8)
        } else {
            let p = (t / 4.2).fract();
            let s = (p * TAU).sin();
            (-0.9 + s * -0.9, s * -1.3)
        };

        // Pequenos movimentos independentes das orelhas (5.0s e 4.5s).
        let ear_l_p = (t / 5.0).fract();
        let ear_l_deg = if ear_l_p > 0.70 && ear_l_p < 0.88 {
            let k = (ear_l_p - 0.70) / 0.18;
            -((k * std::f32::consts::PI).sin() * 7.0)
        } else {
            0.0
        };
        let ear_r_p = (t / 4.5).fract();
        let ear_r_deg = if ear_r_p > 0.52 && ear_r_p < 0.70 {
            let k = (ear_r_p - 0.52) / 0.18;
            (k * std::f32::consts::PI).sin() * 7.0
        } else {
            0.0
        };

        // Olhos: olhar suave (6.4s), ou focado para cima-direita em `Thinking`.
        let (eye_dx, eye_dy) = if mood == MascotMood::Thinking {
            (1.2, -2.2)
        } else {
            let p = (t / 6.4).fract();
            let dx = if p < 0.18 {
                0.0
            } else if p < 0.40 {
                -2.4 * smoothstep(p, 0.18, 0.25)
            } else if p < 0.64 {
                lerp(-2.4, 2.4, smoothstep(p, 0.40, 0.48))
            } else if p < 0.84 {
                lerp(2.4, 0.0, smoothstep(p, 0.64, 0.72))
            } else {
                0.0
            };
            let dy = if p < 0.64 {
                0.0
            } else if p < 0.84 {
                -1.8 * smoothstep(p, 0.64, 0.72)
            } else {
                lerp(-1.8, 0.0, smoothstep(p, 0.84, 0.92))
            };
            (dx, dy)
        };

        // Piscar natural (4.6s) com fechamento rápido em dois momentos por ciclo.
        let bp = (t / 4.6).fract();
        let blink_scale = if mood == MascotMood::Done || mood == MascotMood::Error {
            1.0
        } else if (0.42..=0.46).contains(&bp) {
            let k = ((bp - 0.42) / 0.04 * std::f32::consts::PI).sin();
            1.0 - 0.92 * k
        } else if (0.89..=0.93).contains(&bp) {
            let k = ((bp - 0.89) / 0.04 * std::f32::consts::PI).sin();
            1.0 - 0.92 * k
        } else {
            1.0
        };

        // Boca falando (0.52s) ou aberta em `Attention`.
        let talk_open = match mood {
            MascotMood::Speaking => {
                let p = (t / 0.52).fract();
                0.15 + 0.85 * ((p * TAU).sin().abs())
            }
            MascotMood::Attention => 1.0,
            _ => 0.0,
        };

        Self {
            head_dy,
            head_rot_deg,
            ear_l_deg,
            ear_r_deg,
            eye_dx,
            eye_dy,
            blink_scale,
            talk_open,
        }
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

fn smoothstep(x: f32, edge0: f32, edge1: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn rotate_around(x: f32, y: f32, cx: f32, cy: f32, deg: f32) -> (f32, f32) {
    let rad = deg.to_radians();
    let (s, c) = rad.sin_cos();
    let dx = x - cx;
    let dy = y - cy;
    (cx + dx * c - dy * s, cy + dx * s + dy * c)
}

struct Xform {
    ox: f32,
    oy: f32,
    scale: f32,
    head_dy: f32,
    head_rot: f32,
    local_pivot: Option<(f32, f32, f32)>,
}

impl Xform {
    fn pt(&self, x: f32, y: f32) -> Point<Pixels> {
        let (x, y) = match self.local_pivot {
            Some((px_, py_, deg)) => rotate_around(x, y, px_, py_, deg),
            None => (x, y),
        };
        let (x, y) = rotate_around(x, y, 50.0, 52.0, self.head_rot);
        let y = y + self.head_dy;
        point(px(self.ox + x * self.scale), px(self.oy + y * self.scale))
    }

    fn with_local(&self, px_: f32, py_: f32, deg: f32) -> Self {
        Self {
            ox: self.ox,
            oy: self.oy,
            scale: self.scale,
            head_dy: self.head_dy,
            head_rot: self.head_rot,
            local_pivot: Some((px_, py_, deg)),
        }
    }
}

fn paint_ellipse(
    window: &mut Window,
    xf: &Xform,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    color: u32,
) {
    let mut b = PathBuilder::fill();
    let steps = 16;
    for i in 0..steps {
        let a = (i as f32 / steps as f32) * TAU;
        let p = xf.pt(cx + a.cos() * rx, cy + a.sin() * ry);
        if i == 0 {
            b.move_to(p);
        } else {
            b.line_to(p);
        }
    }
    b.close();
    if let Ok(path) = b.build() {
        window.paint_path(path, rgb(color));
    }
}

fn paint_mascot(
    bounds: Bounds<Pixels>,
    mood: MascotMood,
    frame: MascotFrame,
    theme: Theme,
    window: &mut Window,
) {
    let bw: f32 = bounds.size.width.into();
    let bh: f32 = bounds.size.height.into();
    let side = bw.min(bh);
    let ox = f32::from(bounds.origin.x) + (bw - side) * 0.5;
    let oy = f32::from(bounds.origin.y) + (bh - side) * 0.5;
    let scale = side / 100.0;
    let stroke_w = (1.8 * scale).max(0.75);
    let stroke_col = if theme.dark { 0xc8d3e2 } else { 0x64748b };
    let fur_col = 0xf4f7fc;
    let ear_fur_col = 0xf3f6fb;
    let ink_col = 0x182233;
    let accent = mood.chevron_color(theme);

    let head_xf = Xform {
        ox,
        oy,
        scale,
        head_dy: frame.head_dy,
        head_rot: frame.head_rot_deg,
        local_pivot: None,
    };

    // Orelha esquerda
    let ear_l = head_xf.with_local(31.0, 34.0, frame.ear_l_deg);
    {
        let mut b = PathBuilder::fill();
        b.move_to(ear_l.pt(23.0, 41.0));
        b.line_to(ear_l.pt(20.0, 15.0));
        b.curve_to(ear_l.pt(24.0, 13.0), ear_l.pt(20.0, 11.0));
        b.line_to(ear_l.pt(42.0, 29.0));
        b.close();
        if let Ok(path) = b.build() {
            window.paint_path(path, rgb(ear_fur_col));
        }
        let mut s = PathBuilder::stroke(px(stroke_w));
        s.move_to(ear_l.pt(23.0, 41.0));
        s.line_to(ear_l.pt(20.0, 15.0));
        s.curve_to(ear_l.pt(24.0, 13.0), ear_l.pt(20.0, 11.0));
        s.line_to(ear_l.pt(42.0, 29.0));
        if let Ok(path) = s.build() {
            window.paint_path(path, rgb(stroke_col));
        }
        let mut inner = PathBuilder::fill();
        inner.move_to(ear_l.pt(26.0, 36.0));
        inner.line_to(ear_l.pt(24.5, 19.0));
        inner.curve_to(ear_l.pt(26.8, 18.5), ear_l.pt(24.5, 17.0));
        inner.line_to(ear_l.pt(37.5, 29.0));
        inner.close();
        if let Ok(path) = inner.build() {
            window.paint_path(path, rgb(theme.acc));
        }
    }

    // Orelha direita
    let ear_r = head_xf.with_local(69.0, 34.0, frame.ear_r_deg);
    {
        let mut b = PathBuilder::fill();
        b.move_to(ear_r.pt(77.0, 41.0));
        b.line_to(ear_r.pt(80.0, 15.0));
        b.curve_to(ear_r.pt(76.0, 13.0), ear_r.pt(80.0, 11.0));
        b.line_to(ear_r.pt(58.0, 29.0));
        b.close();
        if let Ok(path) = b.build() {
            window.paint_path(path, rgb(ear_fur_col));
        }
        let mut s = PathBuilder::stroke(px(stroke_w));
        s.move_to(ear_r.pt(77.0, 41.0));
        s.line_to(ear_r.pt(80.0, 15.0));
        s.curve_to(ear_r.pt(76.0, 13.0), ear_r.pt(80.0, 11.0));
        s.line_to(ear_r.pt(58.0, 29.0));
        if let Ok(path) = s.build() {
            window.paint_path(path, rgb(stroke_col));
        }
        let mut inner = PathBuilder::fill();
        inner.move_to(ear_r.pt(74.0, 36.0));
        inner.line_to(ear_r.pt(75.5, 19.0));
        inner.curve_to(ear_r.pt(73.2, 18.5), ear_r.pt(75.5, 17.0));
        inner.line_to(ear_r.pt(62.5, 29.0));
        inner.close();
        if let Ok(path) = inner.build() {
            window.paint_path(path, rgb(theme.acc));
        }
    }

    // Cabeça da raposa Flux
    let build_head = |mut b: PathBuilder| -> Option<Path> {
        b.move_to(head_xf.pt(50.0, 26.0));
        b.cubic_bezier_to(head_xf.pt(77.0, 49.0), head_xf.pt(64.0, 26.0), head_xf.pt(75.0, 35.0));
        b.line_to(head_xf.pt(82.0, 54.0));
        b.line_to(head_xf.pt(75.0, 59.0));
        b.line_to(head_xf.pt(78.0, 64.0));
        b.cubic_bezier_to(head_xf.pt(50.0, 76.0), head_xf.pt(70.0, 72.0), head_xf.pt(60.0, 76.0));
        b.cubic_bezier_to(head_xf.pt(22.0, 64.0), head_xf.pt(40.0, 76.0), head_xf.pt(30.0, 72.0));
        b.line_to(head_xf.pt(25.0, 59.0));
        b.line_to(head_xf.pt(18.0, 54.0));
        b.line_to(head_xf.pt(23.0, 49.0));
        b.cubic_bezier_to(head_xf.pt(50.0, 26.0), head_xf.pt(25.0, 35.0), head_xf.pt(36.0, 26.0));
        b.close();
        b.build().ok()
    };
    if let Some(path) = build_head(PathBuilder::fill()) {
        window.paint_path(path, rgb(fur_col));
    }
    if let Some(path) = build_head(PathBuilder::stroke(px(stroke_w))) {
        window.paint_path(path, rgb(stroke_col));
    }

    // Marca chevron na testa (cor do humor real)
    {
        let mut b = PathBuilder::fill();
        b.move_to(head_xf.pt(44.0, 35.0));
        b.line_to(head_xf.pt(50.0, 40.5));
        b.line_to(head_xf.pt(56.0, 35.0));
        b.line_to(head_xf.pt(50.0, 37.3));
        b.close();
        if let Ok(path) = b.build() {
            window.paint_path(path, rgb(accent));
        }
    }

    // Olhos
    match mood {
        MascotMood::Done => {
            let mut b = PathBuilder::stroke(px((2.6 * scale).max(1.0)));
            b.move_to(head_xf.pt(33.0, 52.0));
            b.curve_to(head_xf.pt(43.0, 52.0), head_xf.pt(38.0, 46.5));
            b.move_to(head_xf.pt(57.0, 52.0));
            b.curve_to(head_xf.pt(67.0, 52.0), head_xf.pt(62.0, 46.5));
            if let Ok(path) = b.build() {
                window.paint_path(path, rgb(ink_col));
            }
        }
        MascotMood::Error => {
            let mut b = PathBuilder::stroke(px((2.0 * scale).max(0.9)));
            b.move_to(head_xf.pt(33.0, 47.0));
            b.line_to(head_xf.pt(42.0, 50.0));
            b.move_to(head_xf.pt(67.0, 47.0));
            b.line_to(head_xf.pt(58.0, 50.0));
            if let Ok(path) = b.build() {
                window.paint_path(path, rgb(ink_col));
            }
            paint_ellipse(window, &head_xf, 38.0, 53.0, 3.6, 3.6, ink_col);
            paint_ellipse(window, &head_xf, 62.0, 53.0, 3.6, 3.6, ink_col);
        }
        _ => {
            let ry = 5.6 * frame.blink_scale;
            let dx = frame.eye_dx;
            let dy = frame.eye_dy;
            paint_ellipse(window, &head_xf, 38.0 + dx, 51.0 + dy, 5.1, ry, ink_col);
            paint_ellipse(window, &head_xf, 62.0 + dx, 51.0 + dy, 5.1, ry, ink_col);
            if frame.blink_scale > 0.35 {
                let hr = 1.7 * frame.blink_scale.min(1.0);
                paint_ellipse(window, &head_xf, 36.2 + dx, 48.8 + dy, hr, hr, 0xffffff);
                paint_ellipse(window, &head_xf, 60.2 + dx, 48.8 + dy, hr, hr, 0xffffff);
            }
        }
    }

    // Nariz
    {
        let mut b = PathBuilder::fill();
        b.move_to(head_xf.pt(46.8, 59.5));
        b.cubic_bezier_to(head_xf.pt(53.2, 59.5), head_xf.pt(48.4, 58.2), head_xf.pt(51.6, 58.2));
        b.cubic_bezier_to(head_xf.pt(50.0, 62.6), head_xf.pt(53.4, 61.0), head_xf.pt(51.6, 62.6));
        b.cubic_bezier_to(head_xf.pt(46.8, 59.5), head_xf.pt(48.4, 62.6), head_xf.pt(46.6, 61.0));
        b.close();
        if let Ok(path) = b.build() {
            window.paint_path(path, rgb(ink_col));
        }
    }

    // Boca
    match mood {
        MascotMood::Error => {
            let mut b = PathBuilder::stroke(px((1.9 * scale).max(0.8)));
            b.move_to(head_xf.pt(45.0, 67.0));
            b.curve_to(head_xf.pt(55.0, 67.0), head_xf.pt(50.0, 63.8));
            if let Ok(path) = b.build() {
                window.paint_path(path, rgb(ink_col));
            }
        }
        MascotMood::Attention => {
            paint_ellipse(window, &head_xf, 50.0, 66.2, 2.7, 2.2, ink_col);
        }
        MascotMood::Speaking if frame.talk_open > 0.48 => {
            let ry = 1.1 + 1.7 * frame.talk_open;
            let rx = 2.3 + 0.6 * frame.talk_open;
            paint_ellipse(window, &head_xf, 50.0, 66.2, rx, ry, ink_col);
        }
        _ => {
            let mut b = PathBuilder::stroke(px((1.9 * scale).max(0.8)));
            b.move_to(head_xf.pt(43.5, 64.5));
            b.curve_to(head_xf.pt(50.0, 65.0), head_xf.pt(47.0, 68.0));
            b.curve_to(head_xf.pt(56.5, 64.5), head_xf.pt(53.0, 68.0));
            if let Ok(path) = b.build() {
                window.paint_path(path, rgb(ink_col));
            }
        }
    }
}

/// Entidade isolada do personagem Flux: apenas esta view é re-renderizada nos ticks de animação.
pub struct MascotView {
    size: f32,
    mood: MascotMood,
    theme: Theme,
    animate: bool,
    anim_start: Instant,
    tick_task: Option<Task<()>>,
    pub(crate) tick_count: u64,
}

impl MascotView {
    pub fn new(size: f32, theme: Theme) -> Self {
        Self {
            size,
            mood: MascotMood::Idle,
            theme,
            animate: false,
            anim_start: Instant::now(),
            tick_task: None,
            tick_count: 0,
        }
    }

    #[cfg(test)]
    pub fn is_running(&self) -> bool {
        self.tick_task.is_some()
    }

    /// Atualiza props sem notificar o `Shell`. Inicia/cancela o timer local conforme `animate`.
    pub fn sync(
        &mut self,
        mood: MascotMood,
        size: f32,
        animate: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) {
        let changed = self.mood != mood
            || (self.size - size).abs() > f32::EPSILON
            || self.theme != theme
            || self.animate != animate;
        self.mood = mood;
        self.size = size;
        self.theme = theme;
        self.animate = animate;

        if animate {
            if self.tick_task.is_none() {
                self.tick_task = Some(cx.spawn(async move |this, cx| {
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(CONTINUOUS_ANIM_MS))
                            .await;
                        let keep = this
                            .update(cx, |m, cx| {
                                if !m.animate {
                                    m.tick_task = None;
                                    return false;
                                }
                                m.tick_count = m.tick_count.wrapping_add(1);
                                cx.notify();
                                true
                            })
                            .unwrap_or(false);
                        if !keep {
                            break;
                        }
                    }
                }));
            }
        } else {
            self.tick_task = None;
        }

        if changed {
            cx.notify();
        }
    }

    /// Pausa imediatamente quando oculto ou coberto por modal.
    pub fn pause(&mut self) {
        self.animate = false;
        self.tick_task = None;
    }
}

impl Render for MascotView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let mood = self.mood;
        let theme = self.theme;
        let animate = self.animate;
        let anim_start = self.anim_start;

        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(self.size))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let t = if animate {
                            anim_start.elapsed().as_secs_f32()
                        } else {
                            0.0
                        };
                        let frame = MascotFrame::sample(t, mood, animate);
                        paint_mascot(bounds, mood, frame, theme, window);
                    },
                )
                .size_full(),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn mood_follows_real_state_priority_attention_over_working() {
        assert_eq!(
            derive_assistant_mood(true, true, true, true, true),
            MascotMood::Error
        );
        // Atenção (aprovação, pergunta, conflito, WaitingInput) prevalece sobre Working/Speaking.
        assert_eq!(
            derive_assistant_mood(false, true, true, true, false),
            MascotMood::Attention
        );
        assert_eq!(
            derive_assistant_mood(false, true, true, false, false),
            MascotMood::Attention
        );
        // Streaming só ativa Speaking quando working e o último item é texto ativo.
        assert_eq!(
            derive_assistant_mood(false, false, true, true, false),
            MascotMood::Speaking
        );
        assert_eq!(
            derive_assistant_mood(false, false, true, false, false),
            MascotMood::Thinking
        );
        assert_eq!(
            derive_assistant_mood(false, false, false, false, true),
            MascotMood::Done
        );
        assert_eq!(
            derive_assistant_mood(false, false, false, false, false),
            MascotMood::Idle
        );
    }

    #[core::prelude::v1::test]
    fn frame_blinks_drifts_and_freezes_when_paused_or_reduced() {
        let static_idle = MascotFrame::sample(2.02, MascotMood::Idle, false);
        assert_eq!(static_idle.blink_scale, 1.0);
        assert_eq!(static_idle.eye_dx, 0.0);
        assert_eq!(static_idle.head_dy, 0.0);

        // No meio da piscada em t = 4.6 * 0.44 = 2.024s.
        let blinking = MascotFrame::sample(4.6 * 0.44, MascotMood::Idle, true);
        assert!(blinking.blink_scale < 0.25, "esperado olho quase fechado");

        // Olhos se movem suavemente durante ciclo idle.
        let drifting = MascotFrame::sample(6.4 * 0.30, MascotMood::Idle, true);
        assert!(drifting.eye_dx < -1.5);

        // Falando abre a boca ao longo do ciclo.
        let speaking = MascotFrame::sample(0.13, MascotMood::Speaking, true);
        assert!(speaking.talk_open > 0.7);
    }
}
