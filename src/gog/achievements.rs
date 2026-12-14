//! Conquistas de um jogo na GOG.

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use reqwest::Client;
use serde::Deserialize;

use super::PREFIX;
use crate::{
    api::achievements::{Achievement, Record, in_order},
    i18n::{tr, translate},
};

pub const BASE_URL: &str = "https://gameplay.gog.com";

/// Como `api::achievements::fetch`. A lista já vem com a situação da conta.
pub async fn fetch(
    http: &Client,
    base: &str,
    access_token: &str,
    account: &str,
    product: &str,
) -> Result<Vec<Achievement>> {
    #[derive(Deserialize)]
    struct List {
        items: Vec<Item>,
    }
    #[derive(Deserialize)]
    struct Item {
        achievement_key: String,
        #[serde(default)]
        visible: Option<bool>,
        name: String,
        #[serde(default)]
        description: Option<String>,
        image_url_unlocked: Option<String>,
        image_url_locked: Option<String>,
        date_unlocked: Option<String>,
    }
    let user = account.strip_prefix(PREFIX).unwrap_or(account);
    let list: List = http
        .get(format!(
            "{base}/clients/{product}/users/{user}/achievements"
        ))
        .bearer_auth(access_token)
        .send()
        .await
        .context(tr!("não consegui falar com a GOG"))?
        .error_for_status()
        .context(tr!("a GOG não mostrou as conquistas desta conta"))?
        .json()
        .await
        .context(tr!("as conquistas vieram num formato inesperado"))?;
    let achievements = list.items.into_iter().map(|item| {
        let unlocked = item.date_unlocked.is_some();
        let secret = item.visible == Some(false) && !unlocked;
        let icon = if unlocked {
            item.image_url_unlocked
        } else {
            item.image_url_locked
        };
        Achievement {
            name: item.achievement_key,
            title: if secret {
                translate("Conquista secreta").into()
            } else {
                item.name
            },
            description: if secret {
                translate("Continue jogando para descobrir.").into()
            } else {
                item.description.unwrap_or_default()
            },
            icon: icon.filter(|url| url.starts_with("https://")),
            // A GOG não diz quantos a têm.
            rarity: 0.0,
            record: Record {
                unlocked,
                date: item.date_unlocked.as_deref().and_then(date),
                progress: 0.0,
            },
        }
    });
    Ok(in_order(achievements.collect()))
}

/// Com ou sem os dois pontos no fuso.
fn date(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .or_else(|_| DateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%z"))
        .ok()
        .map(|date| date.with_timezone(&Utc))
}
