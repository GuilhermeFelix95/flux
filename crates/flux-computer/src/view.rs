//! A captura que o modelo vê e a conversão das coordenadas dela para o desktop.

use anyhow::{Context, Result, ensure};
use image::{ImageFormat, imageops::FilterType};
use std::io::Cursor;

use crate::Monitor;

/// Acima disto os modelos reduzem a imagem por conta própria e erram o clique.
const MAX_SIDE: u32 = 1366;

#[derive(Debug, Clone)]
pub struct View {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// Retângulo lógico do desktop que a imagem cobre.
    area: Monitor,
}

impl View {
    /// `png` é a captura de todos os monitores; `monitors` dá o retângulo lógico dela.
    pub fn new(png: Vec<u8>, monitors: &[Monitor]) -> Result<Self> {
        let area = bounds(monitors).context("nenhum monitor disponível")?;
        let full = image::load_from_memory_with_format(&png, ImageFormat::Png)?;
        // A imagem nunca passa do tamanho lógico: com escala de 200% ela cai pela metade.
        let limit = MAX_SIDE.min(area.width.max(area.height) as u32);
        let (png, width, height) = if full.width().max(full.height()) <= limit {
            (png, full.width(), full.height())
        } else {
            let small = full.resize(limit, limit, FilterType::Triangle);
            let mut out = Cursor::new(Vec::new());
            small.write_to(&mut out, ImageFormat::Png)?;
            (out.into_inner(), small.width(), small.height())
        };
        Ok(Self {
            png,
            width,
            height,
            area,
        })
    }

    /// Ponto da imagem para a posição no desktop.
    pub fn to_desktop(&self, x: f64, y: f64) -> Result<(f64, f64)> {
        ensure!(
            x >= 0.0 && y >= 0.0 && x < f64::from(self.width) && y < f64::from(self.height),
            "({x}, {y}) está fora da captura de {}x{}",
            self.width,
            self.height
        );
        Ok((
            f64::from(self.area.x) + x * f64::from(self.area.width) / f64::from(self.width),
            f64::from(self.area.y) + y * f64::from(self.area.height) / f64::from(self.height),
        ))
    }
}

fn bounds(monitors: &[Monitor]) -> Option<Monitor> {
    let x = monitors.iter().map(|m| m.x).min()?;
    let y = monitors.iter().map(|m| m.y).min()?;
    let right = monitors.iter().map(|m| m.x + m.width).max()?;
    let bottom = monitors.iter().map(|m| m.y + m.height).max()?;
    Some(Monitor {
        x,
        y,
        width: right - x,
        height: bottom - y,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(width, height)
            .write_to(&mut out, ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn clicks_on_the_reduced_image_land_on_the_desktop_point() {
        let monitors = [Monitor {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        }];
        let view = View::new(png(3840, 2160), &monitors).unwrap();
        assert_eq!((view.width, view.height), (1366, 768));
        let (x, y) = view.to_desktop(683.0, 384.0).unwrap();
        assert_eq!((x.round(), y.round()), (960.0, 540.0));
        assert!(view.to_desktop(1366.0, 0.0).is_err());
    }

    #[test]
    fn a_monitor_left_of_the_primary_keeps_its_offset() {
        let monitors = [
            Monitor {
                x: -800,
                y: 0,
                width: 800,
                height: 600,
            },
            Monitor {
                x: 0,
                y: 0,
                width: 800,
                height: 600,
            },
        ];
        let view = View::new(png(1600, 600), &monitors).unwrap();
        assert_eq!((view.width, view.height), (1366, 512));
        assert_eq!(view.to_desktop(0.0, 0.0).unwrap(), (-800.0, 0.0));
    }
}
