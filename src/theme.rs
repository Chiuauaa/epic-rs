//! Aparência escolhida pela pessoa. Um tema é só dados: pode vir de outra pessoa,
//! então nada nele é executado nem buscado na rede.

use std::{fs, path::Path};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::i18n::tr;

/// Um tema tem centenas de bytes; mais que isto não é um tema.
const MAX_FILE: u64 = 64 * 1024;
/// Contraste mínimo do texto sobre o fundo (WCAG, texto normal).
const MIN_CONTRAST: f64 = 4.5;

/// Cor opaca, escrita como `#rrggbb`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Color(pub u8, pub u8, pub u8);

impl Color {
    /// Luminância relativa, de 0 a 1.
    fn luminance(self) -> f64 {
        let linear = |part: u8| {
            let part = f64::from(part) / 255.0;
            if part <= 0.04045 {
                part / 12.92
            } else {
                ((part + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(self.0) + 0.7152 * linear(self.1) + 0.0722 * linear(self.2)
    }

    pub fn contrast(self, other: Self) -> f64 {
        let (one, two) = (self.luminance(), other.luminance());
        (one.max(two) + 0.05) / (one.min(two) + 0.05)
    }

    /// Preto ou branco, o que se lê melhor em cima desta cor.
    pub fn ink(self) -> Self {
        let (black, white) = (Self(0x12, 0x12, 0x12), Self(0xff, 0xff, 0xff));
        if self.contrast(black) >= self.contrast(white) {
            black
        } else {
            white
        }
    }

    /// `share` de 0 (esta cor) a 1 (a outra).
    pub fn mix(self, other: Self, share: f64) -> Self {
        let blend = |a: u8, b: u8| {
            (f64::from(a) + (f64::from(b) - f64::from(a)) * share.clamp(0.0, 1.0)).round() as u8
        };
        Self(
            blend(self.0, other.0),
            blend(self.1, other.1),
            blend(self.2, other.2),
        )
    }
}

impl TryFrom<String> for Color {
    type Error = String;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        let bytes = text
            .strip_prefix('#')
            .and_then(|digits| hex::decode(digits).ok());
        match bytes.as_deref() {
            Some([red, green, blue]) => Ok(Self(*red, *green, *blue)),
            _ => Err(tr!("cor inválida: {text:?}; use o formato #rrggbb")),
        }
    }
}

impl From<Color> for String {
    fn from(color: Color) -> Self {
        format!("#{:02x}{:02x}{:02x}", color.0, color.1, color.2)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Theme {
    pub name: String,
    pub base: Color,
    pub panel: Color,
    pub text: Color,
    pub accent: Color,
    /// Raio dos cantos, de 0 (retos) a 20.
    pub corners: u8,
    /// Tamanho das capas em porcentagem, de 70 a 150.
    pub covers: u8,
    /// Quanto da imagem de fundo aparece, de 0 a 60%.
    pub backdrop: u8,
}

impl Default for Theme {
    fn default() -> Self {
        Self::preset(
            "Âmbar",
            (0x0e, 0x10, 0x14),
            (0x15, 0x18, 0x1e),
            (0xf2, 0xa9, 0x3b),
        )
    }
}

impl Theme {
    fn preset(name: &str, base: (u8, u8, u8), panel: (u8, u8, u8), accent: (u8, u8, u8)) -> Self {
        let color = |(red, green, blue)| Color(red, green, blue);
        Self {
            name: name.to_owned(),
            base: color(base),
            panel: color(panel),
            text: Color(0xf1, 0xf2, 0xf4),
            accent: color(accent),
            corners: 6,
            covers: 100,
            backdrop: 25,
        }
    }

    /// Os que vêm com o programa, com o padrão primeiro.
    pub fn presets() -> Vec<Self> {
        vec![
            Self::default(),
            Self::preset(
                "Oceano",
                (0x0a, 0x12, 0x1c),
                (0x10, 0x1b, 0x29),
                (0x4c, 0xb3, 0xf0),
            ),
            Self::preset(
                "Floresta",
                (0x0c, 0x13, 0x10),
                (0x13, 0x1d, 0x18),
                (0x6c, 0xc9, 0x7f),
            ),
            Self::preset(
                "Violeta",
                (0x12, 0x0e, 0x1a),
                (0x1b, 0x15, 0x27),
                (0xb4, 0x8c, 0xff),
            ),
            Self::preset("Preto", (0, 0, 0), (0x0c, 0x0c, 0x0c), (0xff, 0xff, 0xff)),
            Self {
                text: Color(0x1b, 0x1d, 0x22),
                ..Self::preset(
                    "Claro",
                    (0xf4, 0xf5, 0xf7),
                    (0xff, 0xff, 0xff),
                    (0x9a, 0x55, 0x00),
                )
            },
        ]
    }

    /// Traz os números para as faixas que a tela suporta.
    fn fit(mut self) -> Self {
        self.corners = self.corners.min(20);
        self.covers = self.covers.clamp(70, 150);
        self.backdrop = self.backdrop.min(60);
        self.name = self.name.trim().chars().take(40).collect();
        self
    }

    /// O texto se lê nos dois fundos?
    pub fn is_legible(&self) -> bool {
        [self.base, self.panel]
            .iter()
            .all(|back| self.text.contrast(*back) >= MIN_CONTRAST)
    }

    pub fn import(path: &Path) -> Result<Self> {
        let read = || tr!("não consegui ler {}", path.display());
        let size = fs::metadata(path).with_context(read)?.len();
        ensure!(size <= MAX_FILE, tr!("isso não é um tema do epic-rs"));
        let theme: Self = serde_json::from_slice(&fs::read(path).with_context(read)?)
            .context(tr!("isso não é um tema do epic-rs"))?;
        let theme = theme.fit();
        ensure!(
            theme.is_legible(),
            tr!("neste tema o texto some no fundo; mude uma das cores")
        );
        Ok(theme)
    }

    pub fn export(&self, path: &Path) -> Result<()> {
        fs::write(path, serde_json::to_vec_pretty(self)?)
            .with_context(|| tr!("não consegui gravar {}", path.display()))
    }
}
