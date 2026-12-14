//! Conquistas: as que o jogo tem e as que a conta já desbloqueou.

use std::{cmp::Reverse, collections::HashMap};

use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use reqwest::Client;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

use super::graphql;
use crate::i18n::{self, tr, translate};

pub use super::graphql::BASE_URL;

const LIST: &str = "query($sandbox: String!, $locale: String!) {
  Achievement { productAchievementsRecordBySandbox(sandboxId: $sandbox, locale: $locale) {
    achievements { achievement {
      name hidden XP rarity { percent }
      unlockedDisplayName unlockedDescription unlockedIconLink
      lockedDisplayName lockedDescription lockedIconLink
    } }
  } }
}";
const RECORDS: &str = "query($account: String!, $sandbox: String!) {
  PlayerProfile { playerProfile(epicAccountId: $account) { relationship } }
  PlayerAchievement { playerAchievementGameRecordsBySandbox(epicAccountId: $account, sandboxId: $sandbox) {
    records { playerAchievements { playerAchievement {
      achievementName unlocked unlockDate progress
    } } }
  } }
}";

#[derive(Debug, Clone, PartialEq)]
pub struct Achievement {
    pub name: String,
    pub title: String,
    pub description: String,
    pub icon: Option<String>,
    /// Parte dos jogadores que a tem, em %.
    pub rarity: f64,
    pub record: Record,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Record {
    pub unlocked: bool,
    pub date: Option<DateTime<Utc>>,
    /// De 0 a 1.
    pub progress: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Definition {
    name: String,
    #[serde(default)]
    hidden: Option<bool>,
    rarity: Option<Rarity>,
    unlocked_display_name: Option<String>,
    unlocked_description: Option<String>,
    unlocked_icon_link: Option<String>,
    locked_display_name: Option<String>,
    locked_description: Option<String>,
    locked_icon_link: Option<String>,
}

#[derive(Deserialize)]
struct Rarity {
    percent: Option<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlayerRecord {
    achievement_name: String,
    #[serde(default)]
    unlocked: Option<bool>,
    unlock_date: Option<String>,
    progress: Option<f64>,
}

impl Definition {
    fn with(self, record: Record) -> Achievement {
        let secret = self.hidden == Some(true) && !record.unlocked;
        let (title, description, icon) = if record.unlocked {
            (
                self.unlocked_display_name,
                self.unlocked_description,
                self.unlocked_icon_link,
            )
        } else {
            (
                self.locked_display_name,
                self.locked_description,
                self.locked_icon_link,
            )
        };
        Achievement {
            title: if secret {
                translate("Conquista secreta").into()
            } else {
                title.unwrap_or_else(|| self.name.clone())
            },
            description: if secret {
                translate("Continue jogando para descobrir.").into()
            } else {
                description.unwrap_or_default()
            },
            icon: icon.filter(|url| url.starts_with("https://")),
            rarity: self.rarity.and_then(|r| r.percent).unwrap_or(0.0),
            name: self.name,
            record,
        }
    }
}

/// Conquistas do jogo com o progresso da conta: primeiro as desbloqueadas, da mais
/// nova para a mais antiga, e depois as mais perto de sair. Vazia se o jogo não
/// tem conquistas.
pub async fn fetch(
    http: &Client,
    base: &str,
    access_token: &str,
    account: &str,
    sandbox: &str,
) -> Result<Vec<Achievement>> {
    let data = graphql::ask(
        http,
        base,
        None,
        LIST,
        &json!({ "sandbox": sandbox, "locale": i18n::current().epic() }),
    )
    .await?;
    let list: Vec<Definition> = items(
        &data,
        "/Achievement/productAchievementsRecordBySandbox/achievements",
        "achievement",
    )?;
    if list.is_empty() {
        return Ok(Vec::new());
    }
    let mut records = fetch_records(http, base, access_token, account, sandbox).await?;
    let list: Vec<Achievement> = list
        .into_iter()
        .map(|definition| {
            let record = records.remove(&definition.name).unwrap_or_default();
            definition.with(record)
        })
        .collect();
    Ok(in_order(list))
}

/// Na ordem em que `fetch` as devolve.
pub fn in_order(mut list: Vec<Achievement>) -> Vec<Achievement> {
    list.sort_by(|a, b| {
        let key = |item: &Achievement| (Reverse(item.record.unlocked), Reverse(item.record.date));
        key(a)
            .cmp(&key(b))
            .then(b.record.progress.total_cmp(&a.record.progress))
            .then(b.rarity.total_cmp(&a.rarity))
    });
    list
}

/// Código da conquista → situação na conta. Só traz as que já têm progresso.
pub async fn fetch_records(
    http: &Client,
    base: &str,
    access_token: &str,
    account: &str,
    sandbox: &str,
) -> Result<HashMap<String, Record>> {
    let data = graphql::ask(
        http,
        base,
        Some(access_token),
        RECORDS,
        &json!({ "account": account, "sandbox": sandbox }),
    )
    .await?;
    // Sem reconhecer a sessão, a loja responde como se nada tivesse sido desbloqueado.
    let relation = data.pointer("/PlayerProfile/playerProfile/relationship");
    ensure!(
        relation.and_then(Value::as_str) == Some("SELF"),
        tr!("a Epic não mostrou as conquistas desta conta")
    );
    let records = data.pointer("/PlayerAchievement/playerAchievementGameRecordsBySandbox/records");
    let mut found = HashMap::new();
    for record in records.and_then(Value::as_array).into_iter().flatten() {
        let list: Vec<PlayerRecord> = items(record, "/playerAchievements", "playerAchievement")?;
        found.extend(list.into_iter().map(|record| {
            let date = record.unlock_date.as_deref();
            (
                record.achievement_name,
                Record {
                    unlocked: record.unlocked == Some(true),
                    date: date.and_then(|date| date.parse().ok()),
                    progress: record.progress.unwrap_or(0.0).clamp(0.0, 1.0),
                },
            )
        }));
    }
    Ok(found)
}

/// Lista em que cada item vem dentro de um objeto com uma chave só.
fn items<T: DeserializeOwned>(data: &Value, path: &str, key: &str) -> Result<Vec<T>> {
    let list = data.pointer(path).and_then(Value::as_array);
    list.into_iter()
        .flatten()
        .filter_map(|item| item.get(key))
        .map(|item| {
            T::deserialize(item).context(tr!("as conquistas vieram num formato inesperado"))
        })
        .collect()
}
