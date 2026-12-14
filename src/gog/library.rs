//! Jogos que a conta da GOG possui.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::{Context, Result, ensure};
use futures_util::{StreamExt, stream};
use reqwest::Client;
use serde::Deserialize;

use super::PREFIX;
use crate::i18n::tr;
use crate::library::GameEntry;

pub const BASE_URL: &str = "https://embed.gog.com";
pub const API_URL: &str = "https://api.gog.com";
/// Cem jogos por página; mais que isto é resposta errada.
const MAX_PAGES: u32 = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Game {
    pub id: u64,
    pub title: String,
    /// Endereço da arte, sem o tamanho nem a extensão.
    pub image: Option<String>,
    pub windows: bool,
    pub linux: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    total_pages: u32,
    products: Vec<Product>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Product {
    id: u64,
    title: String,
    #[serde(default)]
    image: String,
    #[serde(default)]
    is_game: bool,
    #[serde(default)]
    works_on: Systems,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct Systems {
    windows: bool,
    linux: bool,
}

pub async fn fetch(http: &Client, base: &str, access_token: &str) -> Result<Vec<Game>> {
    let mut games = Vec::new();
    let mut page = 1;
    loop {
        let found: Page = http
            .get(format!("{base}/account/getFilteredProducts"))
            .query(&[("mediaType", "1"), ("page", &page.to_string())])
            .bearer_auth(access_token)
            .send()
            .await
            .context(tr!("não consegui falar com a GOG"))?
            .error_for_status()
            .context(tr!("a GOG recusou a consulta da biblioteca"))?
            .json()
            .await
            .context(tr!("a GOG respondeu num formato inesperado"))?;
        ensure!(
            found.total_pages <= MAX_PAGES,
            tr!("a GOG respondeu num formato inesperado")
        );
        games.extend(found.products.into_iter().filter(|p| p.is_game).map(|p| {
            Game {
                id: p.id,
                title: p.title.trim().to_owned(),
                // Vem como `//images-2.gog.com/…`.
                image: p
                    .image
                    .strip_prefix("//")
                    .map(|rest| format!("https://{rest}")),
                windows: p.works_on.windows,
                linux: p.works_on.linux,
            }
        }));
        if page >= found.total_pages {
            return Ok(games);
        }
        page += 1;
    }
}

/// Capa vertical e imagem larga, cada uma se houver.
type Art = (Option<String>, Option<String>);

/// Junta os jogos das contas na forma da biblioteca. As imagens já conhecidas vêm
/// de `known`; a GOG exige um pedido por jogo para dizer as outras.
pub async fn entries(
    http: &Client,
    api: &str,
    owned: Vec<(String, Vec<Game>)>,
    known: &[GameEntry],
) -> Vec<GameEntry> {
    let mut games: BTreeMap<u64, (Game, BTreeSet<String>)> = BTreeMap::new();
    for (account, list) in owned {
        for game in list.into_iter().filter(|game| game.windows) {
            let entry = games
                .entry(game.id)
                .or_insert_with(|| (game, BTreeSet::new()));
            entry.1.insert(account.clone());
        }
    }
    let known: HashMap<&str, &GameEntry> = known
        .iter()
        .filter(|game| game.tall_image.is_some())
        .map(|game| (game.app_name.as_str(), game))
        .collect();
    let mut entries: Vec<GameEntry> = stream::iter(games)
        .map(|(id, (game, owners))| {
            let app_name = format!("{PREFIX}{id}");
            let old = known.get(app_name.as_str());
            let old = old.map(|game| (game.tall_image.clone(), game.wide_image.clone()));
            async move {
                let (tall_image, wide_image) = match old {
                    Some(art) => art,
                    // Sem imagem, a tela mostra o nome do jogo.
                    None => art(http, api, id).await.unwrap_or_default(),
                };
                GameEntry {
                    title: game.title,
                    app_name,
                    namespace: "gog".into(),
                    catalog_item_id: id.to_string(),
                    owners,
                    tall_image,
                    wide_image,
                    ..GameEntry::default()
                }
            }
        })
        .buffer_unordered(8)
        .collect()
        .await;
    entries.sort_by_key(|game| game.title.to_lowercase());
    entries
}

async fn art(http: &Client, api: &str, id: u64) -> Result<Art> {
    #[derive(Deserialize)]
    struct Product {
        #[serde(rename = "_links")]
        links: Links,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Links {
        box_art_image: Option<Link>,
        galaxy_background_image: Option<Link>,
        background_image: Option<Link>,
    }
    #[derive(Deserialize)]
    struct Link {
        href: String,
    }
    let product: Product = http
        .get(format!("{api}/v2/games/{id}"))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let links = product.links;
    let wide = links.galaxy_background_image.or(links.background_image);
    Ok((
        links.box_art_image.map(|link| link.href),
        wide.map(|link| link.href),
    ))
}
