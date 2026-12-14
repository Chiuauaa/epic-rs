//! Localiza e baixa o manifest da versão atual de um jogo.

use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, StatusCode, Url};
use serde::Deserialize;
use tracing::debug;

use super::parts::Parts;
use crate::i18n::tr;
use crate::{library::GameEntry, manifest};

pub const BASE_URL: &str = "https://launcher-public-service-prod06.ol.epicgames.com";

#[derive(Deserialize)]
struct Response {
    elements: Vec<Build>,
}

#[derive(Deserialize)]
struct Build {
    /// SHA-1 do arquivo de manifest.
    hash: String,
    manifests: Vec<Location>,
    #[serde(rename = "selectiveDownload", default)]
    parts: Vec<Location>,
    #[serde(rename = "sdMetaHash", default)]
    parts_hash: String,
}

/// O mesmo manifest em servidores diferentes. A URL assinada é secreta.
#[derive(Deserialize)]
pub(super) struct Location {
    uri: String,
    #[serde(rename = "queryParams", default)]
    params: Vec<Param>,
}

impl Location {
    /// Pasta do manifest no servidor; os chunks ficam ao lado.
    fn folder(&self) -> Option<String> {
        let path = self.uri.split('?').next()?;
        path.rsplit_once('/').map(|(folder, _)| folder.to_owned())
    }
}

#[derive(Deserialize)]
struct Param {
    name: String,
    value: String,
}

pub struct ManifestDownload {
    pub bytes: Vec<u8>,
    /// Endereços base dos chunks, com o que funcionou em primeiro lugar.
    pub servers: Vec<String>,
    pub parts: Parts,
}

/// Baixa o manifest da versão para Windows, com o SHA-1 conferido.
pub async fn fetch_manifest(
    http: &Client,
    access_token: &str,
    base: &str,
    game: &GameEntry,
) -> Result<ManifestDownload> {
    let mut url = Url::parse(base).context(tr!("endereço do serviço inválido"))?;
    url.path_segments_mut()
        .ok()
        .context(tr!("endereço do serviço inválido"))?
        .pop_if_empty()
        .extend("launcher/api/public/assets/v2/platform/Windows/namespace".split('/'))
        .extend([&game.namespace, "catalogItem", &game.catalog_item_id])
        .extend(["app", &game.app_name, "label", "Live"]);
    let response = http
        .get(url)
        .bearer_auth(access_token)
        .send()
        .await
        .context(tr!("não consegui falar com o serviço de downloads"))?;
    if response.status() == StatusCode::NOT_FOUND {
        bail!(tr!(
            "a Epic não oferece download para Windows de {}",
            game.title
        ));
    }
    let response: Response = response
        .error_for_status()
        .context(tr!("o serviço de downloads recusou o pedido"))?
        .json()
        .await
        .context(tr!(
            "o serviço de downloads respondeu num formato inesperado"
        ))?;
    let build = response
        .elements
        .into_iter()
        .next()
        .context(tr!("a Epic não informou nenhuma versão do jogo"))?;

    let mut last_error = None;
    for (index, location) in build.manifests.iter().enumerate() {
        match download(http, location, &build.hash).await {
            Ok(bytes) => {
                let mut servers: Vec<String> = build
                    .manifests
                    .iter()
                    .filter_map(|location| location.folder())
                    .collect();
                if index < servers.len() {
                    servers.rotate_left(index);
                }
                return Ok(ManifestDownload {
                    bytes,
                    servers,
                    parts: Parts {
                        places: build.parts,
                        hash: build.parts_hash,
                    },
                });
            }
            Err(error) => {
                debug!("servidor de manifest falhou: {error:#}");
                last_error = Some(error);
            }
        }
    }
    match last_error {
        Some(error) => Err(error.context(tr!("nenhum servidor entregou o manifest"))),
        None => bail!(tr!("a Epic não informou onde está o manifest")),
    }
}

async fn download(http: &Client, location: &Location, hash: &str) -> Result<Vec<u8>> {
    let bytes = get(http, location).await?;
    ensure!(
        hex::encode(manifest::sha1(&bytes)).eq_ignore_ascii_case(hash),
        tr!("o manifest baixado está corrompido")
    );
    Ok(bytes)
}

pub(super) async fn get(http: &Client, location: &Location) -> Result<Vec<u8>> {
    // Os parâmetros já vêm prontos; escapar de novo invalidaria a assinatura.
    let query: Vec<String> = location
        .params
        .iter()
        .map(|param| format!("{}={}", param.name, param.value))
        .collect();
    let mut url = Url::parse(&location.uri).context(tr!("endereço de manifest inválido"))?;
    if !query.is_empty() {
        url.set_query(Some(&query.join("&")));
    }
    let bytes = async {
        http.get(url)
            .send()
            .await?
            .error_for_status()?
            .bytes()
            .await
    }
    .await
    .map_err(reqwest::Error::without_url)?;
    Ok(bytes.into())
}
