//! Os bichinhos dos bots: dez personagens vetoriais com olhos, boca e sono próprios.
//! Cada um é uma entidade em cache, movida pelo mesmo timer do mascote do Flux.

use std::f32::consts::{PI, TAU};

use flux_protocol::tr;
use gpui_kit::prelude::*;
use gpui_kit::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Animal {
    Cat,
    Dog,
    Rabbit,
    Panda,
    Bear,
    Frog,
    Penguin,
    Owl,
    Pig,
    Koala,
}

impl Animal {
    pub const ALL: [Animal; 10] = [
        Self::Cat,
        Self::Dog,
        Self::Rabbit,
        Self::Panda,
        Self::Bear,
        Self::Frog,
        Self::Penguin,
        Self::Owl,
        Self::Pig,
        Self::Koala,
    ];

    /// Valor gravado nas preferências.
    pub fn id(self) -> &'static str {
        match self {
            Self::Cat => "cat",
            Self::Dog => "dog",
            Self::Rabbit => "rabbit",
            Self::Panda => "panda",
            Self::Bear => "bear",
            Self::Frog => "frog",
            Self::Penguin => "penguin",
            Self::Owl => "owl",
            Self::Pig => "pig",
            Self::Koala => "koala",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Cat => tr!("Gatinho", "Kitty"),
            Self::Dog => tr!("Cachorrinho", "Puppy"),
            Self::Rabbit => tr!("Coelho", "Rabbit"),
            Self::Panda => tr!("Panda", "Panda"),
            Self::Bear => tr!("Ursinho", "Bear"),
            Self::Frog => tr!("Sapinho", "Frog"),
            Self::Penguin => tr!("Pinguim", "Penguin"),
            Self::Owl => tr!("Corujinha", "Owl"),
            Self::Pig => tr!("Porquinho", "Pig"),
            Self::Koala => tr!("Coala", "Koala"),
        }
    }

    /// A escolha gravada; sem ela, um bicho fixo sorteado pelo identificador do bot.
    pub fn resolve(saved: Option<&String>, seed: &str) -> Self {
        saved
            .and_then(|id| Self::ALL.into_iter().find(|a| a.id() == id))
            .unwrap_or_else(|| Self::ALL[hash(seed) % Self::ALL.len()])
    }
}

fn hash(text: &str) -> usize {
    text.bytes()
        .fold(7usize, |h, b| h.wrapping_mul(31).wrapping_add(b as usize))
}

/// O que o bot está fazendo de verdade.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PetMood {
    #[default]
    Idle,
    Working,
    Attention,
    Happy,
    Error,
}

/// A cara que aparece; parado, o bicho alterna entre de boa, sorrindo e dormindo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Face {
    Chill,
    Smile,
    Sleep,
    Work,
    Alert,
    Sad,
}

const IDLE_CYCLE: f32 = 20.;

pub fn face(mood: PetMood, t: f32) -> Face {
    match mood {
        PetMood::Working => Face::Work,
        PetMood::Attention => Face::Alert,
        PetMood::Error => Face::Sad,
        PetMood::Happy => Face::Smile,
        PetMood::Idle => match t.rem_euclid(IDLE_CYCLE) {
            p if p < 9. => Face::Chill,
            p if p < 12. => Face::Smile,
            _ => Face::Sleep,
        },
    }
}

/// Abertura dos olhos: pisca duas vezes a cada 4,6 s.
fn blink(t: f32) -> f32 {
    let p = (t / 4.6).rem_euclid(1.);
    for start in [0.40, 0.88] {
        if (start..start + 0.045).contains(&p) {
            return 1. - 0.9 * ((p - start) / 0.045 * PI).sin();
        }
    }
    1.
}

struct Pen<'a> {
    window: &'a mut Window,
    ox: f32,
    oy: f32,
    scale: f32,
    /// Balanço da cabeça.
    dy: f32,
}

impl Pen<'_> {
    fn at(&self, x: f32, y: f32) -> Point<Pixels> {
        point(
            px(self.ox + x * self.scale),
            px(self.oy + (y + self.dy) * self.scale),
        )
    }

    fn oval(&mut self, x: f32, y: f32, rx: f32, ry: f32, color: u32) {
        let mut path = PathBuilder::fill();
        for step in 0..24 {
            let a = step as f32 / 24. * TAU;
            let p = self.at(x + a.cos() * rx, y + a.sin() * ry);
            if step == 0 {
                path.move_to(p);
            } else {
                path.line_to(p);
            }
        }
        path.close();
        if let Ok(path) = path.build() {
            self.window.paint_path(path, rgb(color));
        }
    }

    fn triangle(&mut self, a: (f32, f32), b: (f32, f32), c: (f32, f32), color: u32) {
        let mut path = PathBuilder::fill();
        path.move_to(self.at(a.0, a.1));
        path.line_to(self.at(b.0, b.1));
        path.line_to(self.at(c.0, c.1));
        path.close();
        if let Ok(path) = path.build() {
            self.window.paint_path(path, rgb(color));
        }
    }

    /// Traço curvo de `from` a `to`, puxado por `ctrl`.
    fn curve(&mut self, from: (f32, f32), ctrl: (f32, f32), to: (f32, f32), color: u32) {
        let mut path = PathBuilder::stroke(px((2.6 * self.scale).max(1.)));
        path.move_to(self.at(from.0, from.1));
        path.curve_to(self.at(to.0, to.1), self.at(ctrl.0, ctrl.1));
        if let Ok(path) = path.build() {
            self.window.paint_path(path, rgb(color));
        }
    }
}

const INK: u32 = 0x232733;
const BLUSH: u32 = 0xf2a0ae;
const WHITE: u32 = 0xffffff;

/// Orelhas e cabeça; devolve onde ficam os olhos `(afastamento, altura)` e a boca.
fn head(pen: &mut Pen, animal: Animal, twitch: f32) -> (f32, f32, f32) {
    match animal {
        Animal::Cat => {
            let fur = 0xf2b872;
            pen.triangle((20., 46.), (21. - twitch, 14.), (45., 30.), fur);
            pen.triangle((80., 46.), (79. + twitch, 14.), (55., 30.), fur);
            pen.triangle((26., 38.), (25. - twitch, 22.), (39., 31.), BLUSH);
            pen.triangle((74., 38.), (75. + twitch, 22.), (61., 31.), BLUSH);
            pen.oval(50., 56., 34., 29., fur);
            pen.oval(50., 68., 16., 11., 0xfff3e2);
            for side in [-1.0f32, 1.0] {
                let x = 50. + side * 24.;
                pen.curve((x, 63.), (x + side * 9., 61.), (x + side * 17., 60.), INK);
                pen.curve((x, 68.), (x + side * 9., 69.), (x + side * 17., 71.), INK);
            }
            pen.triangle((46., 61.), (54., 61.), (50., 65.), 0xd9606f);
            (15., 52., 68.)
        }
        Animal::Dog => {
            let fur = 0xe3c08f;
            pen.oval(50., 56., 32., 30., fur);
            pen.oval(19. - twitch * 0.4, 50., 11., 22., 0x9b6b43);
            pen.oval(81. + twitch * 0.4, 50., 11., 22., 0x9b6b43);
            pen.oval(50., 68., 18., 13., 0xfbf0dc);
            pen.oval(50., 62., 6., 4.5, INK);
            pen.oval(50., 78., 4., 3.5, 0xf08a96);
            (14., 49., 71.)
        }
        Animal::Rabbit => {
            let fur = 0xf1eef2;
            pen.oval(36. - twitch * 0.6, 24., 8., 22., fur);
            pen.oval(64. + twitch * 0.6, 24., 8., 22., fur);
            pen.oval(36. - twitch * 0.6, 25., 3.8, 15., BLUSH);
            pen.oval(64. + twitch * 0.6, 25., 3.8, 15., BLUSH);
            pen.oval(50., 63., 31., 26., fur);
            pen.triangle((46., 66.), (54., 66.), (50., 70.), 0xd9606f);
            (13., 58., 73.)
        }
        Animal::Panda => {
            pen.oval(23., 29. - twitch * 0.5, 11., 11., INK);
            pen.oval(77., 29. - twitch * 0.5, 11., 11., INK);
            pen.oval(50., 57., 34., 30., 0xf6f6f8);
            pen.oval(35., 53., 10., 11.5, 0x3a3f4f);
            pen.oval(65., 53., 10., 11.5, 0x3a3f4f);
            pen.oval(50., 66., 5., 3.6, INK);
            (15., 53., 71.)
        }
        Animal::Bear => {
            let fur = 0xb9855c;
            pen.oval(23., 30. - twitch * 0.5, 11., 11., fur);
            pen.oval(77., 30. - twitch * 0.5, 11., 11., fur);
            pen.oval(23., 30. - twitch * 0.5, 5.5, 5.5, 0xf0cfae);
            pen.oval(77., 30. - twitch * 0.5, 5.5, 5.5, 0xf0cfae);
            pen.oval(50., 57., 33., 30., fur);
            pen.oval(50., 68., 16., 12., 0xf0cfae);
            pen.oval(50., 63., 5.5, 4., INK);
            (15., 50., 71.)
        }
        Animal::Frog => {
            let skin = 0x8ccf74;
            pen.oval(31., 36. - twitch * 0.4, 14., 14., skin);
            pen.oval(69., 36. - twitch * 0.4, 14., 14., skin);
            pen.oval(50., 62., 36., 25., skin);
            pen.oval(31., 36. - twitch * 0.4, 9.5, 9.5, WHITE);
            pen.oval(69., 36. - twitch * 0.4, 9.5, 9.5, WHITE);
            (19., 36., 67.)
        }
        Animal::Penguin => {
            let coat = 0x3d4a66;
            pen.oval(50., 55., 33., 34., coat);
            pen.oval(38., 56., 15., 18., WHITE);
            pen.oval(62., 56., 15., 18., WHITE);
            pen.oval(50., 68., 20., 16., WHITE);
            pen.triangle((42., 62.), (58., 62.), (50., 71.), 0xf5a83c);
            (13., 52., 76.)
        }
        Animal::Owl => {
            let feathers = 0x9a7a5f;
            pen.triangle((19., 44.), (22. - twitch, 17.), (42., 30.), feathers);
            pen.triangle((81., 44.), (78. + twitch, 17.), (58., 30.), feathers);
            pen.oval(50., 57., 33., 31., feathers);
            pen.oval(36., 51., 14., 14., 0xf4e6d2);
            pen.oval(64., 51., 14., 14., 0xf4e6d2);
            pen.triangle((45., 61.), (55., 61.), (50., 69.), 0xf5a83c);
            (14., 51., 76.)
        }
        Animal::Pig => {
            let skin = 0xf7b5c0;
            pen.triangle((20., 44.), (20. - twitch, 20.), (43., 31.), 0xee94a4);
            pen.triangle((80., 44.), (80. + twitch, 20.), (57., 31.), 0xee94a4);
            pen.oval(50., 57., 33., 29., skin);
            pen.oval(50., 65., 13., 9., 0xee94a4);
            pen.oval(45.5, 65., 2.2, 3.2, 0x8d4453);
            pen.oval(54.5, 65., 2.2, 3.2, 0x8d4453);
            (16., 50., 77.)
        }
        Animal::Koala => {
            let fur = 0xaab3c2;
            pen.oval(19., 40. - twitch * 0.6, 16., 16., fur);
            pen.oval(81., 40. - twitch * 0.6, 16., 16., fur);
            pen.oval(19., 40. - twitch * 0.6, 9., 9., 0xf1f2f6);
            pen.oval(81., 40. - twitch * 0.6, 9., 9., 0xf1f2f6);
            pen.oval(50., 57., 30., 29., fur);
            pen.oval(50., 60., 8., 11., 0x3a3f4f);
            (16., 52., 76.)
        }
    }
}

fn paint(window: &mut Window, bounds: Bounds<Pixels>, animal: Animal, mood: PetMood, t: f32) {
    let side = f32::from(bounds.size.width).min(f32::from(bounds.size.height));
    let face = face(mood, t);
    // Respiração: mais lenta e funda dormindo, mais rápida trabalhando.
    let (period, depth) = match face {
        Face::Sleep => (5.2, 2.2),
        Face::Work => (1.8, 1.4),
        _ => (4.2, 1.1),
    };
    let mut pen = Pen {
        window,
        ox: f32::from(bounds.origin.x),
        oy: f32::from(bounds.origin.y),
        scale: side / 100.,
        dy: (t / period * TAU).sin() * depth,
    };
    let ear = (t / 5.).rem_euclid(1.);
    let twitch = if (0.70..0.86).contains(&ear) {
        ((ear - 0.70) / 0.16 * PI).sin() * 3.5
    } else {
        0.
    };
    let (spread, eye_y, mouth_y) = head(&mut pen, animal, twitch);

    // Olhar: passeia de um lado a outro; trabalhando, fica para cima.
    let (look_x, look_y) = match face {
        Face::Work => ((t * 2.2).sin() * 2.2, -2.2),
        Face::Chill => ((t * 0.9).sin().clamp(-0.6, 0.6) * 3.5, 0.),
        _ => (0., 0.),
    };
    for dir in [-1.0f32, 1.0] {
        let x = 50. + dir * spread;
        // No escuro do pinguim e do panda o traço precisa ser claro.
        let line = if animal == Animal::Panda { WHITE } else { INK };
        match face {
            Face::Sleep => pen.curve((x - 6., eye_y), (x, eye_y + 5.), (x + 6., eye_y), line),
            Face::Smile => pen.curve(
                (x - 6., eye_y + 2.),
                (x, eye_y - 6.),
                (x + 6., eye_y + 2.),
                line,
            ),
            _ => {
                let open = if face == Face::Alert { 1. } else { blink(t) };
                let r = if face == Face::Alert { 6.4 } else { 5.2 };
                if animal == Animal::Panda {
                    pen.oval(x, eye_y, r + 0.8, (r + 0.8) * open, WHITE);
                }
                pen.oval(x + look_x, eye_y + look_y, r, r * open, INK);
                if open > 0.5 {
                    pen.oval(x + look_x - 1.6, eye_y + look_y - 1.8, 1.8, 1.8, WHITE);
                }
                if face == Face::Sad {
                    pen.curve(
                        (x - 6. * dir, eye_y - 8.),
                        (x, eye_y - 10.),
                        (x + 6. * dir, eye_y - 12.),
                        line,
                    );
                }
            }
        }
        pen.oval(x + dir * 7., eye_y + 11., 4.6, 2.6, BLUSH);
    }

    // Boca: bicos e focinhos já desenhados só ganham a expressão por baixo.
    let y = mouth_y;
    let wide = if animal == Animal::Frog { 16. } else { 6. };
    match face {
        Face::Alert => pen.oval(50., y + 2., 3., 3.4, INK),
        Face::Sad => pen.curve(
            (50. - wide, y + 4.),
            (50., y - 2.),
            (50. + wide, y + 4.),
            INK,
        ),
        Face::Smile => pen.curve((50. - wide, y), (50., y + 8.), (50. + wide, y), INK),
        Face::Sleep => pen.oval(50., y + 1.5, 2.2, 2.2, INK),
        _ => pen.curve((50. - wide, y), (50., y + 4.5), (50. + wide, y), INK),
    }

    if face == Face::Sleep {
        // Dois "z" subindo, um atrás do outro.
        pen.dy = 0.;
        for lag in [0.0f32, 0.5] {
            let p = (t / 2.6 + lag).rem_euclid(1.);
            let size = 5. + p * 5.;
            let (x, y) = (74. + p * 14., 28. - p * 24.);
            for (from, to) in [
                ((x, y), (x + size, y)),
                ((x + size, y), (x, y + size)),
                ((x, y + size), (x + size, y + size)),
            ] {
                let mid = ((from.0 + to.0) / 2., (from.1 + to.1) / 2.);
                pen.curve(from, mid, to, 0x8ea2d8);
            }
        }
    }
}

fn drawing(animal: Animal, mood: PetMood, t: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| paint(window, bounds, animal, mood, t),
    )
    .size_full()
}

/// Pose parada, para onde repetir o bicho sem mexer (mensagens antigas).
pub fn still(animal: Animal, size: f32) -> impl IntoElement {
    div()
        .flex_none()
        .size(px(size))
        .child(drawing(animal, PetMood::Idle, 0.))
}

pub struct PetView {
    animal: Animal,
    mood: PetMood,
    size: f32,
    animate: bool,
    phase: f32,
    /// Cada bot fica num ponto diferente do ciclo.
    offset: f32,
}

impl PetView {
    pub fn new(seed: &str, size: f32) -> Self {
        Self {
            animal: Animal::Cat,
            mood: PetMood::Idle,
            size,
            animate: false,
            phase: 0.,
            offset: (hash(seed) % 90) as f32 / 10.,
        }
    }

    pub fn sync(&mut self, animal: Animal, mood: PetMood, cx: &mut Context<Self>) {
        if (self.animal, self.mood) != (animal, mood) {
            (self.animal, self.mood) = (animal, mood);
            cx.notify();
        }
    }

    pub fn tick(&mut self, elapsed: f32, cx: &mut Context<Self>) {
        (self.animate, self.phase) = (true, elapsed);
        cx.notify();
    }

    pub fn pause(&mut self, cx: &mut Context<Self>) {
        if self.animate {
            (self.animate, self.phase) = (false, 0.);
            cx.notify();
        }
    }
}

impl Render for PetView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let t = if self.animate {
            self.phase + self.offset
        } else {
            0.
        };
        div()
            .flex_none()
            .size(px(self.size))
            .child(drawing(self.animal, self.mood, t))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn an_idle_pet_chills_smiles_and_sleeps_while_work_overrides_it() {
        assert_eq!(face(PetMood::Idle, 1.), Face::Chill);
        assert_eq!(face(PetMood::Idle, 10.), Face::Smile);
        assert_eq!(face(PetMood::Idle, 15.), Face::Sleep);
        assert_eq!(face(PetMood::Working, 15.), Face::Work);
        assert_eq!(Animal::resolve(Some(&"owl".into()), "x"), Animal::Owl);
        assert_eq!(Animal::resolve(None, "x"), Animal::resolve(None, "x"));
    }
}
