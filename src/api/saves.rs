//! Saves na nuvem da Epic. O envio só acrescenta: nada é apagado daqui.

use std::{collections::HashMap, time::Duration};

use anyhow::{Context, Result};
use reqwest::Client;
use serde::Deserialize;

use crate::i18n::tr;
use crate::{download::chunk, manifest::Chunk};

pub const BASE_URL: &str = "https://datastorage-public-service-liveegs.live.use1a.on.epicgames.com";

/// Tudo o que a nuvem guarda de um jogo numa conta.
#[derive(Deserialize)]
pub struct CloudFiles {
    files: HashMap<String, CloudFile>,
}

#[derive(Deserialize)]
struct CloudFile {
    /// Endereço assinado, secreto e com prazo curto.
    #[serde(rename = "readLink")]
    link: Option<String>,
    #[serde(rename = "writeLink")]
    write_link: Option<String>,
}

/// Envia arquivos na ordem dada. Os nomes são relativos à pasta do jogo.
pub async fn upload(
    http: &Client,
    access_token: &str,
    base: &str,
    account_id: &str,
    app_name: &str,
    files: Vec<(String, Vec<u8>)>,
) -> Result<()> {
    let names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
    let links: CloudFiles = http
        .post(format!(
            "{base}/api/v1/access/egstore/savesync/{account_id}/{app_name}/"
        ))
        .bearer_auth(access_token)
        .json(&serde_json::json!({ "files": names }))
        .send()
        .await
        .context(tr!("não consegui falar com a nuvem de saves"))?
        .error_for_status()
        .context(tr!("a nuvem de saves recusou o envio"))?
        .json()
        .await
        .context(tr!("a nuvem de saves respondeu num formato inesperado"))?;
    for (name, bytes) in files {
        let link = links
            // Aqui a chave é o nome pedido; na listagem é o caminho completo.
            .files
            .get(&name)
            .and_then(|file| file.write_link.as_ref())
            .context(tr!("a nuvem não autorizou o envio de uma parte"))?;
        async {
            http.put(link)
                .body(bytes)
                .send()
                .await?
                .error_for_status()?;
            Ok(())
        }
        .await
        .map_err(reqwest::Error::without_url)
        .context(tr!("o envio do save falhou"))?;
    }
    Ok(())
}

pub async fn list(
    http: &Client,
    access_token: &str,
    base: &str,
    account_id: &str,
    app_name: &str,
) -> Result<CloudFiles> {
    http.get(format!(
        "{base}/api/v1/access/egstore/savesync/{account_id}/{app_name}/"
    ))
    .bearer_auth(access_token)
    .send()
    .await
    .context(tr!("não consegui falar com a nuvem de saves"))?
    .error_for_status()
    .context(tr!("a nuvem de saves recusou o pedido"))?
    .json()
    .await
    .context(tr!("a nuvem de saves respondeu num formato inesperado"))
}

impl CloudFiles {
    /// Versões guardadas, da mais antiga à mais nova. O nome é a data em UTC.
    pub fn versions(&self) -> Vec<String> {
        let mut versions: Vec<String> = self
            .files
            .keys()
            .filter_map(|key| {
                let (_, name) = key.rsplit_once("/manifests/")?;
                name.strip_suffix(".manifest").map(str::to_owned)
            })
            .collect();
        versions.sort();
        versions
    }

    pub async fn manifest(&self, http: &Client, version: &str) -> Result<Vec<u8>> {
        self.fetch(http, &format!("/manifests/{version}.manifest"))
            .await
    }

    pub async fn chunk(&self, http: &Client, version: u32, info: &Chunk) -> Result<Vec<u8>> {
        let path = format!("/{}", chunk::path(version, info)?);
        chunk::open(&self.fetch(http, &path).await?, info)
    }

    fn find(&self, suffix: &str) -> Option<&CloudFile> {
        self.files
            .iter()
            .find(|(key, _)| key.ends_with(suffix))
            .map(|(_, file)| file)
    }

    async fn fetch(&self, http: &Client, suffix: &str) -> Result<Vec<u8>> {
        let link = self
            .find(suffix)
            .and_then(|file| file.link.as_ref())
            .context(tr!("falta uma parte deste save na nuvem"))?;
        let mut attempt = 0;
        loop {
            let result = async {
                http.get(link)
                    .send()
                    .await?
                    .error_for_status()?
                    .bytes()
                    .await
            }
            .await;
            match result.map_err(reqwest::Error::without_url) {
                Ok(bytes) => return Ok(bytes.into()),
                Err(_) if attempt < 2 => attempt += 1,
                Err(error) => return Err(error).context(tr!("não consegui baixar o save")),
            }
            tokio::time::sleep(Duration::from_millis(500 * attempt)).await;
        }
    }
}
