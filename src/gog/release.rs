//! Versão atual de um jogo da GOG e os servidores liberados para a conta.

use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use reqwest::Client;
use serde::Deserialize;
use serde_json::Value;

use super::build::{self, Meta};
use crate::i18n::{self, tr};
use crate::manifest::gog::{About, join};

/// Onde entra o caminho do pedaço no endereço de um servidor.
pub const SLOT: &str = "{pedaco}";

/// Lista de arquivos da versão atual, no formato que fica guardado com o jogo. Dos
/// complementos, entram os de `owned`.
pub async fn fetch(
    http: &Client,
    content: &str,
    cdn: &str,
    owned: &HashSet<String>,
    product: u64,
) -> Result<Vec<u8>> {
    let build = build::latest(http, content, product)
        .await?
        .context(tr!("a GOG não oferece download deste jogo"))?;
    let meta = build::meta(http, &build).await?;
    let language = language(&meta);
    let mut files = Vec::new();
    for depot in meta.depots_for(&language, owned) {
        let mut found = build::files(http, cdn, depot).await?;
        if depot.product_id != meta.base_product_id {
            for file in &mut found {
                file.addon = Some(depot.product_id.clone());
            }
        }
        files.extend(found);
    }
    join(
        About {
            product: product.to_string(),
            build: build.build_id,
            version: build.version_name,
            dependencies: meta.dependencies.clone(),
            ..About::default()
        },
        files,
    )
}

/// O idioma do programa, se o jogo tiver; senão inglês, senão o que houver.
fn language(meta: &Meta) -> String {
    let offered = meta.languages();
    let short = |code: &str| code.split('-').next().unwrap_or_default().to_lowercase();
    for wanted in [i18n::current().epic(), "en-US"] {
        let exact = offered.iter().find(|code| **code == wanted);
        let close = || offered.iter().find(|code| short(code) == short(wanted));
        if let Some(code) = exact.or_else(close) {
            return (*code).to_owned();
        }
    }
    offered.first().copied().unwrap_or("*").to_owned()
}

/// Endereços assinados, que valem por pouco tempo e só para este jogo.
pub async fn servers(
    http: &Client,
    content: &str,
    access_token: &str,
    product: &str,
) -> Result<Vec<String>> {
    #[derive(Deserialize)]
    struct Answer {
        urls: Vec<Server>,
    }
    #[derive(Deserialize)]
    struct Server {
        url_format: String,
        parameters: BTreeMap<String, Value>,
        #[serde(default)]
        priority: i64,
        #[serde(default)]
        fallback_only: bool,
    }
    let answer: Answer = async {
        http.get(format!("{content}/products/{product}/secure_link"))
            .query(&[("generation", "2"), ("_version", "2"), ("path", "/")])
            .bearer_auth(access_token)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await
    }
    .await
    .map_err(reqwest::Error::without_url)
    .context(tr!("a GOG não liberou o download deste jogo"))?;
    let mut urls = answer.urls;
    urls.sort_by_key(|server| (server.fallback_only, -server.priority));
    let servers: Vec<String> = urls
        .iter()
        .filter_map(|server| expand(&server.url_format, &server.parameters))
        .collect();
    ensure!(
        !servers.is_empty(),
        tr!("a GOG respondeu num formato inesperado")
    );
    Ok(servers)
}

/// Preenche o molde `{base_url}/…{path}…`, deixando o lugar do pedaço depois de
/// `path`, que pode vir antes da assinatura. `None` se sobrar algum marcador.
fn expand(format: &str, parameters: &BTreeMap<String, Value>) -> Option<String> {
    let mut address = String::new();
    let mut rest = format;
    let mut has_path = false;
    while let Some((before, after)) = rest.split_once('{') {
        let (name, after) = after.split_once('}')?;
        address.push_str(before);
        match parameters.get(name)? {
            Value::String(text) if name == "path" => {
                has_path = true;
                address.push_str(text.trim_end_matches('/'));
                address.push('/');
                address.push_str(SLOT);
            }
            Value::String(text) => address.push_str(text),
            Value::Number(number) => address.push_str(&number.to_string()),
            _ => return None,
        }
        rest = after;
    }
    address.push_str(rest);
    let secure = address.starts_with("https://") || cfg!(debug_assertions);
    (has_path && secure).then_some(address)
}

/// Como abrir um jogo instalado.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Start {
    pub exe: String,
    pub arguments: String,
    /// Pasta de trabalho, a partir da do jogo. Vazia se a GOG não disser.
    pub folder: String,
}

/// Lê o `goggame-<número>.info`, que vem com os arquivos do jogo.
pub fn start(dir: &Path, product: &str) -> Result<Start> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Info {
        #[serde(default)]
        play_tasks: Vec<Task>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Task {
        #[serde(default)]
        is_primary: bool,
        #[serde(rename = "type")]
        kind: String,
        #[serde(default)]
        path: String,
        #[serde(default)]
        arguments: String,
        #[serde(default)]
        working_dir: String,
    }
    let path: PathBuf = dir.join(format!("goggame-{product}.info"));
    let bytes = fs::read(&path).with_context(|| tr!("não consegui ler {}", path.display()))?;
    // Alguns começam com a marca de UTF-8 do Windows.
    let text = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    let info: Info =
        serde_json::from_slice(text).with_context(|| tr!("{} está corrompido", path.display()))?;
    let mut tasks: Vec<Task> = info
        .play_tasks
        .into_iter()
        .filter(|task| task.kind == "FileTask" && !task.path.is_empty())
        .collect();
    tasks.sort_by_key(|task| !task.is_primary);
    let task = tasks
        .into_iter()
        .next()
        .context(tr!("a GOG não diz como abrir este jogo"))?;
    Ok(Start {
        exe: task.path,
        arguments: task.arguments,
        folder: task.working_dir,
    })
}
