//! Versões de um jogo e os arquivos de cada uma (formato 2 da GOG).

use std::{collections::HashSet, io::Read};

use anyhow::{Context, Result, ensure};
use flate2::read::ZlibDecoder;
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::i18n::tr;

pub const CONTENT_URL: &str = "https://content-system.gog.com";
pub const CDN_URL: &str = "https://cdn.gog.com";
/// Uma lista de arquivos descomprimida não chega perto disto.
const MAX_JSON: u64 = 512 << 20;

#[derive(Deserialize)]
struct Builds {
    items: Vec<Build>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Build {
    pub build_id: String,
    #[serde(default)]
    pub version_name: String,
    branch: Option<String>,
    generation: u8,
    link: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Meta {
    pub build_id: String,
    pub base_product_id: String,
    pub install_directory: String,
    pub depots: Vec<Depot>,
    /// Componentes do Windows de que o jogo precisa, como o DirectX.
    #[serde(default)]
    pub dependencies: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Depot {
    /// Código da lista de arquivos.
    pub manifest: String,
    pub product_id: String,
    pub languages: Vec<String>,
    #[serde(default)]
    pub os_bitness: Option<Vec<String>>,
    pub size: u64,
    pub compressed_size: u64,
}

#[derive(Deserialize)]
struct DepotFile {
    depot: Items,
}

#[derive(Deserialize)]
struct Items {
    items: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum Entry {
    DepotFile(File),
    /// Pastas e atalhos: as pastas nascem com os arquivos.
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct File {
    /// Vem com `\`, e sai daqui com `/`.
    pub path: String,
    pub chunks: Vec<Chunk>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flags: Vec<String>,
    /// O complemento a que pertence. Quem preenche é `release::fetch`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub addon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    md5: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Chunk {
    pub md5: String,
    pub size: u64,
    /// Também é o nome do pedaço no servidor.
    pub compressed_md5: String,
    pub compressed_size: u64,
}

/// Como conferir um arquivo pronto.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check<'a> {
    Md5(&'a str),
    Sha256(&'a str),
    Empty,
}

impl File {
    pub fn size(&self) -> u64 {
        self.chunks.iter().map(|chunk| chunk.size).sum()
    }

    /// Com um pedaço só, a GOG omite o código do arquivo, que é o do pedaço.
    /// `None` se não há como conferir.
    pub fn check(&self) -> Option<Check<'_>> {
        match (&self.sha256, &self.md5, self.chunks.as_slice()) {
            (Some(hash), ..) => Some(Check::Sha256(hash)),
            (None, Some(hash), _) => Some(Check::Md5(hash)),
            (None, None, [only]) => Some(Check::Md5(&only.md5)),
            (None, None, []) => Some(Check::Empty),
            _ => None,
        }
    }

    /// Arquivos de apoio do instalador, que não vão para a pasta do jogo.
    pub fn is_support(&self) -> bool {
        self.flags.iter().any(|flag| flag == "support")
    }
}

impl Meta {
    /// Idiomas que dá para escolher.
    pub fn languages(&self) -> Vec<&str> {
        let mut found: Vec<&str> = self
            .depots
            .iter()
            .flat_map(|depot| &depot.languages)
            .map(String::as_str)
            .filter(|language| *language != "*")
            .collect();
        found.sort_unstable();
        found.dedup();
        found
    }

    /// Complementos que esta versão traz.
    pub fn addons(&self) -> HashSet<&str> {
        let products = self.depots.iter().map(|depot| depot.product_id.as_str());
        products.filter(|id| *id != self.base_product_id).collect()
    }

    /// O que baixar para este idioma, do jogo e dos complementos em `products`.
    pub fn depots_for(&self, language: &str, products: &HashSet<String>) -> Vec<&Depot> {
        let wanted = |depot: &&Depot| {
            let spoken = depot.languages.iter().any(|l| l == "*" || l == language);
            let ours =
                depot.product_id == self.base_product_id || products.contains(&depot.product_id);
            let bits = depot
                .os_bitness
                .as_ref()
                .is_none_or(|bits| bits.iter().any(|bits| bits == "64"));
            spoken && ours && bits
        };
        self.depots.iter().filter(wanted).collect()
    }
}

/// A versão pública mais nova para Windows. `None` se só há o formato antigo.
pub async fn latest(http: &Client, base: &str, product: u64) -> Result<Option<Build>> {
    let builds: Builds = http
        .get(format!(
            "{base}/products/{product}/os/windows/builds?generation=2"
        ))
        .send()
        .await
        .context(tr!("não consegui falar com a GOG"))?
        .error_for_status()
        .context(tr!("a GOG não oferece download deste jogo"))?
        .json()
        .await
        .context(tr!("a GOG respondeu num formato inesperado"))?;
    // Vem da mais nova para a mais antiga; com `branch` são versões de teste.
    Ok(builds
        .items
        .into_iter()
        .find(|build| build.generation == 2 && build.branch.is_none()))
}

pub async fn meta(http: &Client, build: &Build) -> Result<Meta> {
    let meta: Meta = compressed(http, &build.link).await?;
    ensure!(
        meta.depots.iter().all(|depot| is_md5(&depot.manifest)),
        tr!("a GOG respondeu num formato inesperado")
    );
    Ok(meta)
}

/// Arquivos de um depósito, já com caminhos no formato do programa.
pub async fn files(http: &Client, cdn: &str, depot: &Depot) -> Result<Vec<File>> {
    let url = format!("{cdn}/content-system/v2/meta/{}", folded(&depot.manifest));
    listed(http, &url).await
}

pub(super) async fn listed(http: &Client, url: &str) -> Result<Vec<File>> {
    let list: DepotFile = compressed(http, url).await?;
    let mut files = Vec::new();
    for entry in list.depot.items {
        let Entry::DepotFile(mut file) = entry else {
            continue;
        };
        file.path = file.path.replace('\\', "/");
        ensure!(
            file.check().is_some()
                && file
                    .chunks
                    .iter()
                    .all(|chunk| is_md5(&chunk.md5) && is_md5(&chunk.compressed_md5)),
            tr!("a GOG não disse como conferir {:?}", file.path)
        );
        files.push(file);
    }
    Ok(files)
}

/// `abcdef…` fica em `ab/cd/abcdef…`.
pub fn folded(hash: &str) -> String {
    format!("{}/{}/{hash}", &hash[..2], &hash[2..4])
}

pub(super) fn is_md5(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(super) async fn compressed<T: DeserializeOwned>(http: &Client, url: &str) -> Result<T> {
    let url = Url::parse(url).context(tr!("a GOG respondeu num formato inesperado"))?;
    let bytes = http
        .get(url)
        .send()
        .await
        .context(tr!("não consegui falar com a GOG"))?
        .error_for_status()
        .context(tr!("a GOG não entregou a lista de arquivos"))?
        .bytes()
        .await
        .context(tr!("não consegui falar com a GOG"))?;
    let mut text = Vec::new();
    ZlibDecoder::new(&bytes[..])
        .take(MAX_JSON)
        .read_to_end(&mut text)
        .context(tr!("a lista de arquivos da GOG está corrompida"))?;
    serde_json::from_slice(&text).context(tr!("a GOG respondeu num formato inesperado"))
}
