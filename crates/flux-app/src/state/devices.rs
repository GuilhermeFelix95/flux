use std::sync::Arc;

use flux_protocol::tr;
use gpui_kit::RenderImage;
use qrcode::{Color, QrCode};
use serde::Deserialize;
use serde_json::Value;

use super::{Request, Store};

#[derive(Default)]
pub(crate) struct Devices {
    pub status: Option<Status>,
    pub qr: Option<Arc<RenderImage>>,
    pub busy: bool,
    pub show_addresses: bool,
    pub error: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct Status {
    pub enabled: bool,
    pub listening: bool,
    pub port: Option<u16>,
    pub addresses: Vec<String>,
    pub suggested_address: Option<String>,
    pub pairing: Option<Pairing>,
    pub devices: Vec<Device>,
}

#[derive(Deserialize, PartialEq)]
#[serde(untagged)]
pub(crate) enum Pairing {
    Invite { qr: String },
    Pending { id: String, code: String },
}

#[derive(Deserialize)]
pub(crate) struct Device {
    pub id: String,
    pub label: String,
}

impl Store {
    pub(crate) fn device_call(&mut self, method: &str, params: Value) {
        if self.connected && self.ui_privileged && !self.devices.busy {
            self.devices.busy = true;
            if method != "mobile.status" {
                self.devices.error = None;
            }
            self.call(Request::Devices, method, params);
        }
    }
}

impl Devices {
    pub(super) fn finish(&mut self, result: Result<Value, &str>) {
        self.busy = false;
        let status = match result {
            Ok(value) => serde_json::from_value::<Status>(value).map_err(|_| {
                tr!(
                    "Resposta de dispositivos inválida.",
                    "Invalid device status."
                )
            }),
            Err(error) => Err(error),
        };
        match status {
            Ok(status) => {
                if self.status.as_ref().and_then(|old| old.pairing.as_ref())
                    != status.pairing.as_ref()
                {
                    self.qr = match &status.pairing {
                        Some(Pairing::Invite { qr }) => qr_image(qr),
                        _ => None,
                    };
                }
                self.status = Some(status);
            }
            Err(error) => self.error = Some(error.to_owned()),
        }
    }
}

fn qr_image(value: &str) -> Option<Arc<RenderImage>> {
    let qr = QrCode::new(value.as_bytes()).ok()?;
    let scale = 5;
    let margin = 4 * scale;
    let size = qr.width() * scale + 2 * margin;
    let mut pixels = image::RgbaImage::from_pixel(size as u32, size as u32, image::Rgba([255; 4]));
    for y in 0..qr.width() {
        for x in 0..qr.width() {
            if qr[(x, y)] == Color::Dark {
                for dy in 0..scale {
                    for dx in 0..scale {
                        pixels.put_pixel(
                            (margin + x * scale + dx) as u32,
                            (margin + y * scale + dy) as u32,
                            image::Rgba([0, 0, 0, 255]),
                        );
                    }
                }
            }
        }
    }
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])))
}
