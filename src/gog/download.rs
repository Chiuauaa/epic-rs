//! Download de um jogo da GOG, pedindo endereços novos quando os assinados vencem.

use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Error, Result};
use reqwest::{Client, StatusCode};
use tracing::debug;

use super::{accounts::Accounts, release};
use crate::{
    download::install::{self as files, Options, Place, Progress, Source},
    manifest::Manifest,
};

/// O que é preciso para pedir endereços de download.
pub struct Links {
    pub accounts: Accounts,
    pub account: String,
    pub product: String,
    /// Endereço do serviço, trocável nos testes.
    pub content: String,
}

impl Links {
    async fn servers(&self, http: &Client, product: &str) -> Result<Vec<String>> {
        let token = self.accounts.access_token(&self.account).await?;
        release::servers(http, &self.content, &token, product).await
    }
}

/// Como `files::install`. Se os endereços vencerem no meio, continua com outros.
pub async fn install(
    http: &Client,
    links: &Links,
    manifest: &Manifest,
    manifest_bytes: &[u8],
    place: &Place,
    options: &Options,
    on_progress: &(dyn Fn(Progress) + Sync),
) -> Result<()> {
    let done = AtomicU64::new(0);
    let mut before = None;
    loop {
        let servers = links.servers(http, &links.product).await?;
        let mut addon_servers = Vec::with_capacity(manifest.addons.len());
        for addon in &manifest.addons {
            addon_servers.push(links.servers(http, addon).await?);
        }
        let source = Source {
            http,
            servers: &servers,
            addon_servers: &addon_servers,
            manifest,
            manifest_bytes,
        };
        let result = files::install(source, place.clone(), options, &|progress: Progress| {
            done.fetch_max(progress.done, Ordering::Relaxed);
            on_progress(progress);
        })
        .await;
        let now = done.load(Ordering::Relaxed);
        match result {
            // Sem avanço desde a última troca, o problema não é o prazo.
            Err(error) if is_refused(&error) && before.is_none_or(|before| now > before) => {
                debug!("os endereços da GOG venceram; pedindo outros");
                before = Some(now);
            }
            result => return result,
        }
    }
}

fn is_refused(error: &Error) -> bool {
    error
        .chain()
        .filter_map(|cause| cause.downcast_ref::<reqwest::Error>()?.status())
        .any(|status| {
            [
                StatusCode::UNAUTHORIZED,
                StatusCode::FORBIDDEN,
                StatusCode::GONE,
            ]
            .contains(&status)
        })
}
