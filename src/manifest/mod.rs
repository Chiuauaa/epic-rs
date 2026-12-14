//! Manifest: a lista de arquivos de um jogo e dos pedaços (chunks) que os formam.
//!
//! Existe em dois formatos, binário e JSON; os dois viram a mesma estrutura.

mod binary;
mod json;

use std::{
    collections::{HashMap, HashSet},
    fmt,
};

use anyhow::{Context, Result, bail, ensure};
use sha1::{Digest, Sha1};

use crate::i18n::tr;
use crate::sys;

pub type Sha1Hash = [u8; 20];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Guid(pub [u32; 4]);

impl fmt::Display for Guid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|part| write!(f, "{part:08X}"))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Manifest {
    /// Versão do formato; também define a pasta dos chunks no servidor.
    pub version: u32,
    pub app_name: String,
    pub build_version: String,
    pub launch_exe: String,
    pub launch_command: String,
    pub prereq_name: String,
    pub prereq_path: String,
    pub prereq_args: String,
    pub chunks: Vec<Chunk>,
    pub files: Vec<FileEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    pub guid: Guid,
    pub rolling_hash: u64,
    /// SHA-1 do conteúdo já descomprimido. Formatos antigos podem não trazer.
    pub sha1: Option<Sha1Hash>,
    pub group: u8,
    /// Tamanho descomprimido.
    pub window_size: u32,
    /// Tamanho do download.
    pub file_size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    /// Caminho relativo à pasta do jogo, sempre com `/`.
    pub path: String,
    pub symlink_target: String,
    pub sha1: Sha1Hash,
    pub executable: bool,
    /// Vazio quando o arquivo é obrigatório.
    pub install_tags: Vec<String>,
    pub parts: Vec<ChunkPart>,
}

/// Trecho de um chunk que entra num arquivo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkPart {
    pub guid: Guid,
    pub offset: u32,
    pub size: u32,
}

impl FileEntry {
    pub fn size(&self) -> u64 {
        self.parts.iter().map(|part| u64::from(part.size)).sum()
    }
}

impl Manifest {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let mut manifest = if bytes.starts_with(&binary::MAGIC) {
            binary::parse(bytes)
        } else if bytes.trim_ascii_start().starts_with(b"{") {
            json::parse(bytes)
        } else {
            bail!(tr!("isso não é um manifest da Epic"));
        }
        .context(tr!("não consegui ler o manifest"))?;
        for file in &mut manifest.files {
            file.path = file.path.replace('\\', "/");
        }
        manifest
            .validate()
            .context(tr!("o manifest é inconsistente"))?;
        Ok(manifest)
    }

    /// Espaço ocupado pelo jogo instalado por completo.
    pub fn install_size(&self) -> u64 {
        self.files.iter().map(FileEntry::size).sum()
    }

    /// Total a baixar para instalar tudo.
    pub fn download_size(&self) -> u64 {
        self.chunks.iter().map(|chunk| chunk.file_size).sum()
    }

    /// Os dados vêm da rede e viram caminhos e gravações em disco.
    fn validate(&self) -> Result<()> {
        let mut windows = HashMap::with_capacity(self.chunks.len());
        for chunk in &self.chunks {
            ensure!(
                windows.insert(chunk.guid, chunk.window_size).is_none(),
                tr!("o chunk {} aparece duas vezes", chunk.guid)
            );
        }
        let mut paths = HashSet::with_capacity(self.files.len());
        for file in &self.files {
            ensure!(
                is_safe_path(&file.path),
                tr!("caminho inseguro: {:?}", file.path)
            );
            ensure!(
                paths.insert(&file.path),
                tr!("arquivo repetido: {:?}", file.path)
            );
            for part in &file.parts {
                let window = windows.get(&part.guid).with_context(|| {
                    tr!("{:?} usa o chunk {}, que não existe", file.path, part.guid)
                })?;
                ensure!(
                    u64::from(part.offset) + u64::from(part.size) <= u64::from(*window),
                    tr!("{:?} passa do fim do chunk {}", file.path, part.guid)
                );
            }
        }
        Ok(())
    }
}

/// O caminho precisa continuar dentro da pasta do jogo.
fn is_safe_path(path: &str) -> bool {
    !path.contains([':', '\0'])
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
        // No Windows, nomes como `nul` ou `a.` acabariam em outro lugar.
        && (!cfg!(windows) || path.split('/').all(sys::is_windows_name))
}

pub fn sha1(bytes: &[u8]) -> Sha1Hash {
    Sha1::digest(bytes).into()
}
