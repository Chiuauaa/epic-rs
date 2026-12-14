//! Busca nomes dos jogos no catálogo da Epic.

use std::collections::HashMap;

use anyhow::{Context, Result};
use futures_util::{StreamExt, stream};
use reqwest::{Client, StatusCode};
use serde::Deserialize;

use crate::i18n::tr;
use crate::saves::Rules;

pub const BASE_URL: &str = "https://catalog-public-service-prod06.ol.epicgames.com";

#[derive(Debug, Clone, Deserialize)]
pub struct CatalogItem {
    pub id: String,
    pub title: String,
    pub namespace: String,
    #[serde(default)]
    pub developer: Option<String>,
    #[serde(rename = "customAttributes", default)]
    attributes: HashMap<String, Attribute>,
    #[serde(rename = "keyImages", default)]
    images: Vec<Image>,
    #[serde(default)]
    categories: Vec<Category>,
    /// Presente nos complementos.
    #[serde(rename = "mainGameItem", default)]
    main_game: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
struct Image {
    #[serde(rename = "type")]
    kind: String,
    url: String,
}

#[derive(Debug, Clone, Deserialize)]
struct Category {
    path: String,
}

#[derive(Debug, Clone, Deserialize)]
struct Attribute {
    #[serde(default)]
    value: String,
}

impl CatalogItem {
    /// Capa em pé.
    pub fn tall_image(&self) -> Option<&str> {
        self.image(&["DieselGameBoxTall", "OfferImageTall", "Thumbnail"])
    }

    /// Imagem larga, para o topo da página do jogo.
    pub fn wide_image(&self) -> Option<&str> {
        self.image(&["DieselGameBox", "OfferImageWide", "DieselGameBoxWide"])
    }

    fn image(&self, kinds: &[&str]) -> Option<&str> {
        kinds
            .iter()
            .find_map(|kind| self.images.iter().find(|image| image.kind == *kind))
            .map(|image| image.url.as_str())
            .filter(|url| url.starts_with("https://"))
    }

    /// Complementos e pacotes internos não são jogos para abrir.
    pub fn is_game(&self) -> bool {
        self.main_game
            .as_ref()
            .is_none_or(serde_json::Value::is_null)
            && self
                .categories
                .iter()
                .any(|category| category.path == "games")
            && !self
                .categories
                .iter()
                .any(|category| category.path == "hidden")
    }

    /// Jogo a que este complemento pertence, pelo código no catálogo.
    pub fn addon_of(&self) -> Option<&str> {
        let hidden = self.categories.iter().any(|c| c.path == "hidden");
        let game = self.main_game.as_ref().filter(|_| !hidden)?;
        game.get("id")?.as_str()
    }

    /// O jogo só abre com um comprovante de posse.
    pub fn needs_ownership_token(&self) -> bool {
        self.attribute("OwnershipToken")
            .is_some_and(|value| value.eq_ignore_ascii_case("true"))
    }

    /// Argumentos que a loja acrescenta aos do manifest.
    pub fn extra_command(&self) -> Option<&str> {
        self.attribute("AdditionalCommandLine")
    }

    /// Onde ficam os saves, se o jogo os guarda na nuvem.
    pub fn save_rules(&self) -> Option<Rules> {
        let list = |name| self.attribute(name).unwrap_or_default().to_owned();
        Some(Rules {
            folder: self
                .attribute("CloudSaveFolder")
                .filter(|folder| !folder.trim().is_empty())?
                .trim()
                .to_owned(),
            include: list("CloudIncludeList"),
            exclude: list("CloudExcludeList"),
            mac_folder: list("CloudSaveFolder_MAC"),
            max_size_mb: list("MaxSizeMB").trim().parse().ok(),
        })
    }

    /// A Epic não é consistente nas maiúsculas destes nomes.
    fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, attribute)| attribute.value.as_str())
    }
}

/// Itens por pedido; o endereço não pode crescer sem limite.
const BATCH: usize = 40;

/// Busca os itens do catálogo, de qualquer loja, pelo código. Os que não existem
/// mais ficam de fora.
pub async fn fetch(
    http: &Client,
    access_token: &str,
    base: &str,
    ids: &[&str],
) -> Result<HashMap<String, CatalogItem>> {
    // Um código desconhecido faz o servidor recusar o grupo inteiro; aí o grupo é
    // dividido até isolar o culpado.
    let mut waiting: Vec<&[&str]> = ids.chunks(BATCH).collect();
    let mut found = HashMap::new();
    while !waiting.is_empty() {
        let mut requests = Vec::new();
        for ids in std::mem::take(&mut waiting) {
            requests.push(async move {
                let items = fetch_batch(http, access_token, base, ids).await;
                (ids, items)
            });
        }
        let mut answers = stream::iter(requests).buffer_unordered(4);
        while let Some((ids, items)) = answers.next().await {
            match items? {
                Some(items) => found.extend(items),
                None if ids.len() > 1 => waiting.extend(ids.chunks(ids.len().div_ceil(2))),
                None => {}
            }
        }
    }
    Ok(found)
}

async fn fetch_batch(
    http: &Client,
    access_token: &str,
    base: &str,
    ids: &[&str],
) -> Result<Option<HashMap<String, CatalogItem>>> {
    let query: Vec<(&str, &str)> = ids.iter().map(|id| ("id", *id)).collect();
    let response = http
        .get(format!("{base}/catalog/api/shared/bulk/items"))
        .query(&query)
        .query(&[
            ("country", "BR"),
            ("locale", crate::i18n::current().epic()),
            ("includeMainGameDetails", "true"),
        ])
        .bearer_auth(access_token)
        .send()
        .await
        .context(tr!("não consegui consultar o catálogo"))?;
    if response.status() == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let items = response
        .error_for_status()
        .context(tr!("o catálogo recusou o pedido"))?
        .json()
        .await
        .context(tr!("o catálogo respondeu num formato inesperado"))?;
    Ok(Some(items))
}
