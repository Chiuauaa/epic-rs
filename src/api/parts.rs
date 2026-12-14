//! Partes opcionais de um jogo, como texturas em alta resolução.

use std::collections::BTreeSet;

use anyhow::{Context, Result, ensure};
use reqwest::Client;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::launcher::Location;
use crate::i18n::{self, tr};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub title: String,
    pub about: String,
    pub required: bool,
    /// Já vem marcada.
    pub suggested: bool,
    /// Faz parte da escolha padrão, mas não é mostrada.
    pub hidden: bool,
    /// Etiquetas dos arquivos. A vazia são os arquivos sem etiqueta.
    pub tags: BTreeSet<String>,
}

/// Onde está a lista de partes de uma versão. Poucos jogos têm uma.
#[derive(Default)]
pub struct Parts {
    pub(super) places: Vec<Location>,
    /// SHA-256 do arquivo.
    pub(super) hash: String,
}

impl Parts {
    pub fn exist(&self) -> bool {
        !self.places.is_empty()
    }

    pub async fn fetch(&self, http: &Client) -> Result<Vec<Part>> {
        let mut last_error = None;
        for place in &self.places {
            match self.download(http, place).await {
                Ok(bytes) => return parse(&bytes, i18n::current().code()),
                Err(error) => last_error = Some(error),
            }
        }
        match last_error {
            Some(error) => Err(error.context(tr!("não consegui buscar as partes do jogo"))),
            None => Ok(Vec::new()),
        }
    }

    async fn download(&self, http: &Client, place: &Location) -> Result<Vec<u8>> {
        let bytes = super::launcher::get(http, place).await?;
        ensure!(
            hex::encode(Sha256::digest(&bytes)).eq_ignore_ascii_case(&self.hash),
            tr!("a lista de partes do jogo está corrompida")
        );
        Ok(bytes)
    }
}

/// Etiquetas que valem para uma escolha, com as partes obrigatórias.
pub fn tags(parts: &[Part], chosen: impl Fn(&Part) -> bool) -> BTreeSet<String> {
    parts
        .iter()
        .filter(|part| part.required || chosen(part))
        .flat_map(|part| part.tags.iter().filter(|tag| !tag.is_empty()).cloned())
        .collect()
}

fn parse(bytes: &[u8], language: &str) -> Result<Vec<Part>> {
    let list: Value =
        serde_json::from_slice(bytes).context(tr!("a lista de partes do jogo mudou de formato"))?;
    let data = list["Data"]
        .as_array()
        .context(tr!("a lista de partes do jogo mudou de formato"))?;
    // Os valores de sim e não vêm como texto, e podem faltar.
    let yes = |value: &Value| value == true || value == "true";
    data.iter()
        .map(|part| {
            let text = |key: &str| {
                let own = format!("{key}_{language}");
                // O português só aparece com o país.
                let regional = part.as_object().and_then(|fields| {
                    let prefix = format!("{own}-");
                    fields.iter().find(|(name, _)| name.starts_with(&prefix))
                });
                part[&own]
                    .as_str()
                    .or(regional.and_then(|(_, value)| value.as_str()))
                    .or(part[key].as_str())
                    .unwrap_or_default()
                    .to_owned()
            };
            let tags = part["Tags"]
                .as_array()
                .context(tr!("a lista de partes do jogo mudou de formato"))?;
            Ok(Part {
                title: text("Title"),
                about: text("Description"),
                required: yes(&part["IsRequired"]),
                suggested: yes(&part["IsDefaultSelected"]),
                hidden: yes(&part["Invisible"]),
                tags: tags
                    .iter()
                    .filter_map(|tag| tag.as_str().map(str::to_owned))
                    .collect(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = r#"{ "DataType": "SelDlMeta", "Data": [
        { "Title": "Core", "IsRequired": "true", "Tags": ["base", ""] },
        { "Title": "Textures", "Title_pt-BR": "Texturas", "Title_es": "Texturas HD",
          "Description": "Big.", "IsRequired": "false", "IsDefaultSelected": "false",
          "Tags": ["hd"] },
        { "Title": "Voices", "IsDefaultSelected": "true", "Tags": ["voz", "base"] }
    ] }"#;

    #[test]
    fn parts_come_in_the_language_of_the_program() {
        let titles = |language: &str| -> Vec<String> {
            let parts = parse(LIST.as_bytes(), language).unwrap();
            parts.into_iter().map(|part| part.title).collect()
        };
        assert_eq!(titles("pt"), ["Core", "Texturas", "Voices"]);
        assert_eq!(titles("es"), ["Core", "Texturas HD", "Voices"]);
        assert_eq!(titles("en"), ["Core", "Textures", "Voices"]);
        assert!(parse(b"{}", "pt").is_err());
    }

    #[test]
    fn required_parts_are_always_included() {
        let parts = parse(LIST.as_bytes(), "pt").unwrap();
        let chosen = |choice: fn(&Part) -> bool| -> Vec<String> {
            tags(&parts, choice).into_iter().collect()
        };
        assert_eq!(chosen(|_| false), ["base"]);
        assert_eq!(chosen(|part| part.suggested), ["base", "voz"]);
        assert_eq!(chosen(|_| true), ["base", "hd", "voz"]);
    }
}
