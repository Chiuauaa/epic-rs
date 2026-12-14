//! Avisa quando sai uma versão nova do próprio epic-rs.

use anyhow::{Context, Result};
use reqwest::Client;
use serde::Deserialize;

use crate::i18n::tr;

pub const BASE_URL: &str = "https://api.github.com";
/// Onde a pessoa baixa a versão nova. Fixo, para a resposta não escolher o endereço.
pub const PAGE: &str = "https://github.com/Chiuauaa/epic-rs/releases/latest";

#[derive(Deserialize)]
struct Release {
    tag_name: String,
}

/// A última versão publicada, se for mais nova que `current`.
pub async fn newer(http: &Client, base: &str, current: &str) -> Result<Option<String>> {
    let release: Release = http
        .get(format!("{base}/repos/Chiuauaa/epic-rs/releases/latest"))
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .context(tr!("não consegui procurar uma versão nova do epic-rs"))?
        .error_for_status()
        .context(tr!("não consegui procurar uma versão nova do epic-rs"))?
        .json()
        .await
        .context(tr!("não consegui procurar uma versão nova do epic-rs"))?;
    let latest = numbers(&release.tag_name);
    Ok((latest.is_some() && latest > numbers(current))
        .then(|| release.tag_name.trim_start_matches('v').to_owned()))
}

/// `v1.2.3` em números. `None` para o que não for uma versão final.
fn numbers(version: &str) -> Option<[u64; 3]> {
    let mut parts = version.trim_start_matches('v').split('.');
    let found = [(); 3].map(|()| parts.next()?.parse().ok());
    match (found, parts.next()) {
        ([Some(major), Some(minor), Some(patch)], None) => Some([major, minor, patch]),
        _ => None,
    }
}
