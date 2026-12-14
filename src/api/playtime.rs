//! Tempo de jogo que a Epic registrou.

use std::collections::HashMap;

use anyhow::{Context, Result};
use reqwest::Client;
use serde::Deserialize;

use crate::i18n::tr;

pub const BASE_URL: &str = "https://library-service.live.use1a.on.epicgames.com";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    artifact_id: String,
    #[serde(default)]
    total_time: u64,
}

/// Código do jogo → segundos jogados com a conta.
pub async fn fetch(
    http: &Client,
    access_token: &str,
    base: &str,
    account_id: &str,
) -> Result<HashMap<String, u64>> {
    let records: Vec<Record> = http
        .get(format!(
            "{base}/library/api/public/playtime/account/{account_id}/all"
        ))
        .bearer_auth(access_token)
        .send()
        .await
        .context(tr!("não consegui consultar o tempo de jogo"))?
        .error_for_status()
        .context(tr!("a Epic recusou a consulta do tempo de jogo"))?
        .json()
        .await
        .context(tr!("o tempo de jogo veio num formato inesperado"))?;
    Ok(records
        .into_iter()
        .map(|record| (record.artifact_id, record.total_time))
        .collect())
}
