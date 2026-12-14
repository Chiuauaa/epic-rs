//! Jogos grátis da loja e o endereço que entra nela já conectado.

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use reqwest::Client;
use serde::Deserialize;

use crate::i18n::tr;

pub const BASE_URL: &str = "https://store-site-backend-static.ak.epicgames.com";
/// Início da loja no idioma do programa.
pub fn home() -> String {
    format!(
        "https://store.epicgames.com/{}/",
        crate::i18n::current().epic()
    )
}

/// Página de um jogo.
pub fn page(slug: &str) -> String {
    format!("{}p/{slug}", home())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FreeGame {
    pub title: String,
    pub namespace: String,
    /// Página do jogo na loja.
    pub page: String,
    pub image: Option<String>,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
}

impl FreeGame {
    pub fn is_open(&self, now: DateTime<Utc>) -> bool {
        self.start <= now && now < self.end
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Offer {
    title: String,
    namespace: String,
    #[serde(default)]
    key_images: Vec<Image>,
    product_slug: Option<String>,
    #[serde(default)]
    offer_mappings: Option<Vec<Mapping>>,
    catalog_ns: Option<Namespace>,
    promotions: Option<Promotions>,
}

#[derive(Deserialize)]
struct Image {
    #[serde(rename = "type")]
    kind: String,
    url: String,
}

#[derive(Deserialize)]
struct Namespace {
    #[serde(default)]
    mappings: Option<Vec<Mapping>>,
}

#[derive(Deserialize)]
struct Mapping {
    #[serde(rename = "pageSlug")]
    page_slug: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Promotions {
    #[serde(default)]
    promotional_offers: Vec<Group>,
    #[serde(default)]
    upcoming_promotional_offers: Vec<Group>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Group {
    promotional_offers: Vec<Promotion>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Promotion {
    start_date: Option<DateTime<Utc>>,
    end_date: Option<DateTime<Utc>>,
    discount_setting: Discount,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Discount {
    /// Quanto se paga: zero é de graça.
    discount_percentage: Option<u32>,
}

/// Grátis agora e em breve, na ordem em que começam.
pub async fn fetch_free(http: &Client, base: &str, now: DateTime<Utc>) -> Result<Vec<FreeGame>> {
    let page: serde_json::Value = http
        .get(format!(
            "{base}/freeGamesPromotions?locale={}&country=BR",
            crate::i18n::current().epic()
        ))
        .send()
        .await
        .context(tr!("não consegui falar com a loja"))?
        .error_for_status()
        .context(tr!("a loja recusou o pedido"))?
        .json()
        .await
        .context(tr!("a loja respondeu num formato inesperado"))?;
    let offers = page
        .pointer("/data/Catalog/searchStore/elements")
        .and_then(serde_json::Value::as_array)
        .context(tr!("a loja respondeu num formato inesperado"))?;
    let mut games: Vec<FreeGame> = offers
        .iter()
        // Uma oferta estranha não esconde as outras.
        .filter_map(|offer| Offer::deserialize(offer).ok())
        .filter_map(|offer| free_game(offer, now))
        .collect();
    games.sort_by(|a, b| (a.start, &a.title).cmp(&(b.start, &b.title)));
    Ok(games)
}

fn free_game(offer: Offer, now: DateTime<Utc>) -> Option<FreeGame> {
    let promotions = offer.promotions?;
    let (start, end) = promotions
        .promotional_offers
        .into_iter()
        .chain(promotions.upcoming_promotional_offers)
        .flat_map(|group| group.promotional_offers)
        .filter(|promotion| promotion.discount_setting.discount_percentage == Some(0))
        .filter_map(|promotion| Some((promotion.start_date?, promotion.end_date?)))
        .filter(|(_, end)| *end > now)
        .min()?;
    let mappings = offer.offer_mappings.into_iter().flatten();
    let slug = mappings
        .chain(
            offer
                .catalog_ns
                .and_then(|namespace| namespace.mappings)
                .into_iter()
                .flatten(),
        )
        .map(|mapping| mapping.page_slug)
        .chain(offer.product_slug)
        .map(|slug| slug.trim_end_matches("/home").to_owned())
        .find(|slug| is_slug(slug));
    Some(FreeGame {
        title: offer.title,
        namespace: offer.namespace,
        page: slug.map_or_else(|| format!("{}free-games", home()), |slug| page(&slug)),
        image: ["OfferImageWide", "DieselStoreFrontWide", "Thumbnail"]
            .iter()
            .find_map(|kind| offer.key_images.iter().find(|image| image.kind == *kind))
            .map(|image| image.url.clone())
            .filter(|url| url.starts_with("https://")),
        start,
        end,
    })
}

/// Jogos misteriosos vêm com `[]` no lugar do endereço.
pub(super) fn is_slug(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
}

/// Endereço que entra na conta e segue para `page`. Contém um código de uso
/// único: não pode aparecer em mensagens nem na lista de processos.
pub fn signed_in(page: &str, exchange_code: &str) -> Result<String> {
    let url = reqwest::Url::parse_with_params(
        "https://www.epicgames.com/id/exchange",
        [("exchangeCode", exchange_code), ("redirectUrl", page)],
    )?;
    Ok(url.into())
}
