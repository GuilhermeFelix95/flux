//! Células do terminal para a interface, sem sequências de escape.

use serde::{Deserialize, Serialize};

pub const BOLD: u8 = 1;
pub const ITALIC: u8 = 2;
pub const UNDERLINE: u8 = 4;
pub const INVERSE: u8 = 8;
pub const STRIKE: u8 = 16;
pub const DIM: u8 = 32;
/// Caracteres que ocupam duas colunas.
pub const WIDE: u8 = 64;
/// Célula dentro da seleção do usuário.
pub const SELECTED: u8 = 128;

/// Ausente significa a cor padrão do tema.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Color {
    Indexed(u8),
    Rgb([u8; 3]),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub col: u16,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fg: Option<Color>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bg: Option<Color>,
    #[serde(default)]
    pub flags: u8,
}

/// Só as linhas que mudaram, exceto quando `full`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Frame {
    pub id: String,
    pub cols: u16,
    pub rows: u16,
    pub full: bool,
    pub lines: Vec<(u16, Vec<Run>)>,
    /// Coluna e linha; ausente quando oculto ou fora da tela.
    pub cursor: Option<(u16, u16)>,
    pub alt_screen: bool,
    pub bracketed_paste: bool,
    pub app_cursor: bool,
}
