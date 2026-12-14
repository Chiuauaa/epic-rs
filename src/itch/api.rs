//! Consultas à API da itch.io. A chave só vai para o endereço da API.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, StatusCode};
use serde_json::Value;

use super::PREFIX;
use crate::i18n::tr;
use crate::library::GameEntry;

pub const BASE_URL: &str = "https://api.itch.io";
/// Quinhentos jogos por página; mais que isto é resposta errada.
const MAX_PAGES: u32 = 200;
const PER_PAGE: &str = "500";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Systems {
    pub windows: bool,
    pub linux: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Game {
    pub id: u64,
    pub title: String,
    pub image: Option<String>,
    /// A compra, que libera o download.
    pub key: u64,
    pub systems: Systems,
}

/// Um arquivo que a página do jogo oferece.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upload {
    pub id: u64,
    pub name: String,
    pub size: u64,
    pub systems: Systems,
    pub demo: bool,
    /// Hospedado em outro site, escolhido por quem fez o jogo.
    pub external: bool,
    /// Muda quando o conteúdo muda.
    pub revision: String,
    /// Versão para mostrar.
    pub version: String,
}

/// Quem é o dono da chave: número e nome.
pub async fn profile(http: &Client, base: &str, key: &str) -> Result<(u64, String)> {
    let answer = get(http, &format!("{base}/profile"), key, &[]).await?;
    let user = &answer["user"];
    let name = ["display_name", "username"]
        .into_iter()
        .find_map(|field| user[field].as_str().filter(|name| !name.is_empty()));
    Ok((
        number(&user["id"])?,
        name.context(tr!("a itch.io respondeu num formato inesperado"))?
            .to_owned(),
    ))
}

/// Jogos que a conta comprou ou resgatou e que rodam neste tipo de computador.
pub async fn owned(http: &Client, base: &str, key: &str) -> Result<Vec<Game>> {
    let mut games = Vec::new();
    for page in 1..=MAX_PAGES {
        let query = [("page", page.to_string()), ("per_page", PER_PAGE.into())];
        let found = purchases(http, base, key, &query).await?;
        if found.is_empty() {
            return Ok(games);
        }
        games.extend(found.into_iter().flatten());
    }
    bail!(tr!("a itch.io respondeu num formato inesperado"))
}

/// A compra de um jogo. `None` se a conta não o tem.
pub async fn purchase(http: &Client, base: &str, key: &str, game: u64) -> Result<Option<Game>> {
    let found = purchases(http, base, key, &[("game_ids", game.to_string())]).await?;
    Ok(found.into_iter().flatten().find(|found| found.id == game))
}

/// O que não é jogo para baixar vem como `None`.
async fn purchases(
    http: &Client,
    base: &str,
    key: &str,
    query: &[(&str, String)],
) -> Result<Vec<Option<Game>>> {
    let answer = get(http, &format!("{base}/profile/owned-keys"), key, query).await?;
    list(&answer["owned_keys"])
        .iter()
        .map(|purchase| {
            let game = &purchase["game"];
            let systems = systems(game);
            let wanted = game["classification"]
                .as_str()
                .is_none_or(|is| is == "game")
                && (systems.windows || systems.linux && cfg!(unix));
            if !wanted {
                return Ok(None);
            }
            let image = ["still_cover_url", "cover_url"]
                .into_iter()
                .find_map(|field| game[field].as_str())
                .filter(|url| url.starts_with("https://"));
            Ok(Some(Game {
                id: number(&game["id"])?,
                title: game["title"].as_str().unwrap_or_default().trim().to_owned(),
                image: image.map(str::to_owned),
                key: number(&purchase["id"])?,
                systems,
            }))
        })
        .collect()
}

pub async fn uploads(http: &Client, base: &str, key: &str, game: &Game) -> Result<Vec<Upload>> {
    let query = [("download_key_id", game.key.to_string())];
    let address = format!("{base}/games/{}/uploads", game.id);
    let answer = get(http, &address, key, &query).await?;
    list(&answer["uploads"])
        .iter()
        .filter(|upload| {
            let kind = upload["type"].as_str().unwrap_or("default");
            kind == "default" && !flag(upload, "preorder")
        })
        .map(|upload| {
            let text = |value: &Value| value.as_str().unwrap_or_default().trim().to_owned();
            let (file, shown) = (text(&upload["filename"]), text(&upload["display_name"]));
            let size = upload["size"].as_u64().unwrap_or(0);
            let build = &upload["build"];
            let given = text(&build["user_version"]);
            let (revision, version) = match number(&build["id"]) {
                Ok(id) if !given.is_empty() => (format!("b{id}"), given),
                Ok(id) => (format!("b{id}"), format!("#{}", build["version"])),
                // Sem versões, um arquivo novo tem outro nome ou outro tamanho.
                Err(_) => (format!("{size}-{file}"), text(&upload["updated_at"])),
            };
            Ok(Upload {
                id: number(&upload["id"])?,
                name: if shown.is_empty() { file } else { shown },
                size,
                systems: systems(upload),
                demo: flag(upload, "demo"),
                external: upload["storage"] == "external",
                revision,
                // Só o dia de `2026-12-14T10:00:00Z`.
                version: version.split('T').next().unwrap_or_default().to_owned(),
            })
        })
        .collect()
}

/// Endereço do arquivo na API, que leva ao servidor onde ele está.
pub fn download_url(base: &str, upload: &Upload, game: &Game) -> String {
    format!(
        "{base}/uploads/{}/download?download_key_id={}",
        upload.id, game.key
    )
}

/// Junta os jogos das contas na forma da biblioteca.
pub fn entries(owned: Vec<(String, Vec<Game>)>) -> Vec<GameEntry> {
    let mut games: BTreeMap<u64, (Game, BTreeSet<String>)> = BTreeMap::new();
    for (account, list) in owned {
        for game in list {
            let entry = games
                .entry(game.id)
                .or_insert_with(|| (game, BTreeSet::new()));
            entry.1.insert(account.clone());
        }
    }
    games
        .into_iter()
        .map(|(id, (game, owners))| GameEntry {
            title: game.title,
            app_name: format!("{PREFIX}{id}"),
            namespace: "itch".into(),
            catalog_item_id: id.to_string(),
            owners,
            // A itch.io só tem a imagem larga.
            tall_image: game.image.clone(),
            wide_image: game.image,
            ..GameEntry::default()
        })
        .collect()
}

async fn get(http: &Client, url: &str, key: &str, query: &[(&str, String)]) -> Result<Value> {
    let response = http
        .get(url)
        .query(query)
        .bearer_auth(key)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context(tr!("não consegui falar com a itch.io"))?;
    let status = response.status();
    ensure!(
        status != StatusCode::UNAUTHORIZED && status != StatusCode::FORBIDDEN,
        tr!("a itch.io recusou a chave; crie outra e conecte a conta de novo")
    );
    let answer: Value = response
        .error_for_status()
        .map_err(reqwest::Error::without_url)
        .context(tr!("a itch.io recusou o pedido"))?
        .json()
        .await
        .map_err(reqwest::Error::without_url)
        .context(tr!("a itch.io respondeu num formato inesperado"))?;
    // Alguns erros vêm com o código 200.
    ensure!(
        list(&answer["errors"]).is_empty(),
        tr!("a itch.io recusou o pedido")
    );
    Ok(answer)
}

/// Uma lista vazia pode vir como `{}`.
fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn number(value: &Value) -> Result<u64> {
    value
        .as_u64()
        .context(tr!("a itch.io respondeu num formato inesperado"))
}

/// As características vêm como campos ou numa lista, conforme a versão da API.
fn flag(value: &Value, name: &str) -> bool {
    value[name] == true || list(&value["traits"]).iter().any(|value| value == name)
}

fn systems(value: &Value) -> Systems {
    let platforms = &value["platforms"];
    let has = |name: &str| {
        platforms[name]
            .as_str()
            .is_some_and(|arch| !arch.is_empty())
            || flag(value, &format!("p_{name}"))
    };
    Systems {
        windows: has("windows"),
        linux: has("linux"),
    }
}
