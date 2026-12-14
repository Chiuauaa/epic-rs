//! Componentes do Windows que a GOG guarda para os jogos, como o Visual C++.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use reqwest::Client;
use serde::Deserialize;

use super::build::{self, compressed, folded, is_md5};
use crate::i18n::tr;
use crate::{
    download::install::{self as files, Options, Progress, Source},
    manifest::{
        Manifest,
        gog::{About, join},
    },
};

pub const CDN_URL: &str = "https://gog-cdn-fastly.gog.com/content-system/v2/dependencies";

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Component {
    #[serde(rename = "dependencyId")]
    pub id: String,
    #[serde(default)]
    pub readable_name: String,
    manifest: String,
    pub executable: Executable,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Executable {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub arguments: String,
}

/// Os componentes `wanted` que têm um instalador.
pub async fn find(http: &Client, content: &str, wanted: &[String]) -> Result<Vec<Component>> {
    #[derive(Deserialize)]
    struct Repository {
        repository_manifest: String,
    }
    #[derive(Deserialize)]
    struct List {
        depots: Vec<Component>,
    }
    let repository: Repository = http
        .get(format!("{content}/dependencies/repository?generation=2"))
        .send()
        .await
        .context(tr!("não consegui falar com a GOG"))?
        .error_for_status()
        .context(tr!("a GOG não entregou a lista de componentes"))?
        .json()
        .await
        .context(tr!("a GOG respondeu num formato inesperado"))?;
    let list: List = compressed(http, &repository.repository_manifest).await?;
    let wanted: HashSet<&String> = wanted.iter().collect();
    let found: Vec<Component> = list
        .depots
        .into_iter()
        .filter(|component| wanted.contains(&component.id) && !component.executable.path.is_empty())
        .collect();
    let plain = |id: &str| {
        id.bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    };
    ensure!(
        found.iter().all(|it| plain(&it.id) && is_md5(&it.manifest)),
        tr!("a GOG respondeu num formato inesperado")
    );
    Ok(found)
}

/// Baixa e confere um componente numa pasta de `cache`. Devolve o instalador.
pub async fn download(
    http: &Client,
    cdn: &str,
    component: &Component,
    cache: &Path,
    on_progress: &(dyn Fn(Progress) + Sync),
) -> Result<PathBuf> {
    let list = format!("{cdn}/meta/{}", folded(&component.manifest));
    let bytes = join(
        About {
            product: component.id.clone(),
            build: component.manifest.clone(),
            ..About::default()
        },
        build::listed(http, &list).await?,
    )?;
    let manifest = Manifest::parse(&bytes)?;
    let dir = cache.join("componentes").join(&component.id);
    files::install(
        Source {
            http,
            servers: &[format!("{cdn}/store")],
            addon_servers: &[],
            manifest: &manifest,
            manifest_bytes: &bytes,
        },
        &dir,
        &Options::default(),
        on_progress,
    )
    .await?;
    crate::launch::inside(&dir, &component.executable.path.replace('\\', "/"))
}
