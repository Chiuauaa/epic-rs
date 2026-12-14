//! Busca a biblioteca de jogos de uma conta.

use anyhow::{Context, Result, bail};
use reqwest::{Client, Url};
use serde::Deserialize;

use crate::i18n::tr;

const BASE_URL: &str = "https://library-service.live.use1a.on.epicgames.com";

#[derive(Debug, Clone, Deserialize)]
pub struct LibraryItem {
    #[serde(rename = "appName")]
    pub app_name: String,
    #[serde(rename = "catalogItemId")]
    pub catalog_item_id: String,
    pub namespace: String,
    #[serde(default)]
    pub platform: serde_json::Value,
}

#[derive(Deserialize)]
struct LibraryResponse {
    records: Vec<LibraryItem>,
    #[serde(rename = "responseMetadata")]
    metadata: Option<ResponseMetadata>,
}

#[derive(Deserialize)]
struct ResponseMetadata {
    /// Presente só quando há mais páginas.
    #[serde(rename = "nextCursor")]
    next_cursor: Option<String>,
}

/// Busca todos os itens da biblioteca de uma conta, página por página.
pub async fn fetch_library(http: &Client, access_token: &str) -> Result<Vec<LibraryItem>> {
    fetch_library_from(http, access_token, BASE_URL).await
}

pub async fn fetch_library_from(
    http: &Client,
    access_token: &str,
    base: &str,
) -> Result<Vec<LibraryItem>> {
    let mut items = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut url = Url::parse(&format!("{base}/library/api/public/items"))
            .context(tr!("endereço da biblioteca inválido"))?;
        url.query_pairs_mut().append_pair("includeMetadata", "true");
        if let Some(cursor) = &cursor {
            url.query_pairs_mut().append_pair("cursor", cursor);
        }
        let page: LibraryResponse = http
            .get(url)
            .bearer_auth(access_token)
            .send()
            .await
            .context(tr!("não consegui falar com o serviço de biblioteca"))?
            .error_for_status()
            .context(tr!("a biblioteca recusou o pedido"))?
            .json()
            .await
            .context(tr!("a biblioteca respondeu num formato inesperado"))?;
        items.extend(page.records);

        let next = page.metadata.and_then(|metadata| metadata.next_cursor);
        match next.filter(|next| !next.is_empty()) {
            None => return Ok(items),
            // Melhor falhar do que repetir para sempre ou mostrar uma lista cortada.
            Some(next) if cursor.as_ref() == Some(&next) => {
                bail!(tr!(
                    "a biblioteca repetiu a mesma página; a lista ficaria incompleta"
                ))
            }
            Some(next) => cursor = Some(next),
        }
    }
}
