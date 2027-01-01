//! Sistemas ainda sem motor de controle.

use anyhow::{Result, bail};

use crate::{Button, Key, Monitor, View};

pub async fn on_stop_shortcut(_pressed: impl Fn()) -> Result<()> {
    bail!("sem atalho global neste sistema")
}

pub struct Desktop {
    pub(crate) view: Option<View>,
    pub(crate) opened: std::collections::HashSet<String>,
}

impl Desktop {
    pub async fn open(_token: Option<&str>) -> Result<(Self, Option<String>)> {
        bail!("o controle do computador ainda não funciona neste sistema")
    }

    pub async fn elements(&mut self) -> Result<String> {
        bail!("sem suporte")
    }

    pub async fn windows(&mut self) -> Vec<(String, String)> {
        Vec::new()
    }

    pub fn front_window(&self) -> Option<String> {
        None
    }

    pub async fn press(&self, _element: usize) -> Result<()> {
        bail!("sem suporte")
    }

    pub async fn set_text(&self, _element: usize, _text: &str) -> Result<()> {
        bail!("sem suporte")
    }

    pub fn monitors(&self) -> Vec<Monitor> {
        Vec::new()
    }

    pub async fn screenshot(&self) -> Result<Vec<u8>> {
        bail!("sem suporte")
    }

    pub async fn move_to(&self, _x: f64, _y: f64) -> Result<()> {
        bail!("sem suporte")
    }

    pub async fn button(&self, _button: Button, _pressed: bool) -> Result<()> {
        bail!("sem suporte")
    }

    pub async fn scroll(&self, _dx: f64, _dy: f64) -> Result<()> {
        bail!("sem suporte")
    }

    pub async fn key(&self, _key: Key, _pressed: bool) -> Result<()> {
        bail!("sem suporte")
    }

    pub async fn close(self) -> Result<()> {
        Ok(())
    }
}
