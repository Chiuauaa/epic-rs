//! Um chunk: onde fica no servidor, como baixar e como abrir.

use std::{io::Read, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use flate2::read::ZlibDecoder;
use reqwest::Client;
use tracing::debug;

use super::limit::SPEED;
use crate::gog::release::SLOT;
use crate::i18n::tr;
use crate::manifest::{Chunk, FileHash, Store};

const MAGIC: [u8; 4] = 0xB1FE_3AA2_u32.to_le_bytes();
const COMPRESSED: u8 = 1;
const ENCRYPTED: u8 = 2;
const HAS_SHA1: u8 = 2;
const ATTEMPTS: u32 = 6;

/// Caminho do chunk a partir do endereço base do jogo.
pub fn path(manifest_version: u32, chunk: &Chunk) -> Result<String> {
    let dir = match manifest_version {
        15.. => "ChunksV4",
        6..=14 => "ChunksV3",
        _ => bail!(tr!("manifest antigo demais (versão {manifest_version})")),
    };
    Ok(format!(
        "{dir}/{:02}/{:016X}_{}.chunk",
        chunk.group, chunk.rolling_hash, chunk.guid
    ))
}

/// O mesmo na GOG, onde o nome é o MD5 do conteúdo comprimido.
pub fn gog_path(chunk: &Chunk) -> String {
    crate::gog::build::folded(&chunk.guid.to_string().to_lowercase())
}

/// Baixa e abre um chunk, alternando entre os servidores quando um falha.
pub async fn fetch(
    http: &Client,
    store: Store,
    servers: &[String],
    path: &str,
    chunk: &Chunk,
    retry_delay: Duration,
) -> Result<Vec<u8>> {
    ensure!(!servers.is_empty(), tr!("nenhum servidor de download"));
    let mut attempt = 0;
    loop {
        let server = &servers[attempt as usize % servers.len()];
        let error = match try_fetch(http, store, &address(server, path), chunk).await {
            Ok(data) => return Ok(data),
            Err(error) => error,
        };
        debug!(chunk = %chunk.guid, attempt, "download falhou: {error:#}");
        attempt += 1;
        if attempt == ATTEMPTS {
            return Err(error.context(tr!("não consegui baixar o chunk {}", chunk.guid)));
        }
        tokio::time::sleep(retry_delay * 2_u32.pow(attempt - 1)).await;
    }
}

/// Na GOG a assinatura pode vir depois do caminho, e o servidor traz o lugar dele.
fn address(server: &str, path: &str) -> String {
    if server.contains(SLOT) {
        server.replace(SLOT, path)
    } else {
        format!("{server}/{path}")
    }
}

async fn try_fetch(http: &Client, store: Store, url: &str, chunk: &Chunk) -> Result<Vec<u8>> {
    let bytes = async {
        let mut response = http.get(url).send().await?.error_for_status()?;
        let mut bytes = Vec::new();
        while let Some(part) = response.chunk().await? {
            SPEED.take(part.len()).await;
            bytes.extend_from_slice(&part);
        }
        Ok(bytes)
    }
    .await
    .map_err(reqwest::Error::without_url)?;
    let chunk = chunk.clone();
    // Descomprimir e conferir ocupa a CPU; não pode travar as outras conexões.
    tokio::task::spawn_blocking(move || match store {
        Store::Epic => open(&bytes, &chunk),
        Store::Gog => open_gog(&bytes, &chunk),
        Store::Package => bail!(tr!("o pacote mudou durante a instalação; tente de novo")),
    })
    .await?
}

/// Na GOG o pedaço é só o conteúdo comprimido, sem cabeçalho.
pub fn open_gog(bytes: &[u8], chunk: &Chunk) -> Result<Vec<u8>> {
    let hash = chunk.hash.context(tr!("chunk corrompido"))?;
    let data = inflate(bytes, chunk.window_size)?;
    ensure!(hash.matches(&data), tr!("chunk corrompido"));
    Ok(data)
}

/// Descomprime até um byte além do esperado, o que basta para notar o excesso.
fn inflate(bytes: &[u8], window_size: u32) -> Result<Vec<u8>> {
    let mut data = Vec::with_capacity(window_size.min(1 << 20) as usize);
    ZlibDecoder::new(bytes)
        .take(u64::from(window_size) + 1)
        .read_to_end(&mut data)
        .context(tr!("não consegui descomprimir o chunk"))?;
    Ok(data)
}

/// Confere e descomprime o conteúdo de um chunk.
pub fn open(bytes: &[u8], chunk: &Chunk) -> Result<Vec<u8>> {
    let field = |start: usize, len: usize| {
        bytes
            .get(start..start + len)
            .context(tr!("chunk cortado no cabeçalho"))
    };
    let number = |start| anyhow::Ok(u32::from_le_bytes(field(start, 4)?.try_into()?));
    ensure!(field(0, 4)? == MAGIC, tr!("isso não é um chunk"));
    let version = number(4)?;
    let header_size = number(8)? as usize;
    let stored_size = number(12)? as usize;
    for (index, part) in chunk.guid.0.iter().enumerate() {
        ensure!(number(16 + index * 4)? == *part, tr!("veio o chunk errado"));
    }
    let storage = field(40, 1)?[0];
    ensure!(storage & ENCRYPTED == 0, tr!("chunk criptografado"));
    let stored = bytes.get(header_size..).context(tr!("chunk cortado"))?;
    ensure!(stored.len() == stored_size, tr!("chunk com tamanho errado"));

    let data = if storage & COMPRESSED != 0 {
        inflate(stored, chunk.window_size)?
    } else {
        stored.to_vec()
    };
    ensure!(
        data.len() <= chunk.window_size as usize,
        tr!("chunk maior que o esperado")
    );

    // Manifests antigos não trazem o SHA-1; nesse caso vale o do próprio chunk.
    let expected = match chunk.hash {
        Some(hash) => Some(hash),
        None if version >= 2 && field(61, 1)?[0] & HAS_SHA1 != 0 => {
            Some(FileHash::Sha1(field(41, 20)?.try_into()?))
        }
        None => None,
    };
    if let Some(expected) = expected {
        ensure!(expected.matches(&data), tr!("chunk corrompido"));
    }
    Ok(data)
}
