//! Versão de um jogo que veio num pacote só, como os da itch.io. A lista de arquivos
//! é feita aqui, a partir do pacote aberto, e fica guardada com o jogo.

use std::{
    collections::HashMap,
    fs::File,
    io::{ErrorKind, Read},
    path::Path,
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{Chunk, ChunkPart, FileEntry, FileHash, Guid, Manifest, Store};
use crate::i18n::tr;

/// Começo do arquivo guardado, que o separa dos manifests das lojas.
pub const MAGIC: &[u8] = b"{\"package\":1,";

const PIECE: usize = 4 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct Stored {
    package: u8,
    #[serde(flatten)]
    about: About,
    files: Vec<Item>,
}

/// De onde o pacote veio e como abrir o jogo.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct About {
    pub upload: u64,
    /// Identifica o conteúdo do pacote na loja.
    pub revision: String,
    pub version: String,
    pub launch_exe: String,
}

#[derive(Serialize, Deserialize)]
struct Item {
    path: String,
    sha256: String,
    executable: bool,
    /// Código e tamanho de cada pedaço, na ordem.
    pieces: Vec<(String, u32)>,
}

/// Lê cada arquivo de `dir` e monta a lista. `files` são caminhos com `/` e se o
/// arquivo é um programa.
pub fn build(dir: &Path, about: About, files: &[(String, bool)]) -> Result<Vec<u8>> {
    let mut items = Vec::with_capacity(files.len());
    let mut buffer = vec![0; PIECE];
    for (path, executable) in files {
        let mut file =
            File::open(dir.join(path)).with_context(|| tr!("não consegui ler {}", path))?;
        let (mut whole, mut pieces) = (Sha256::new(), Vec::new());
        loop {
            let size = fill(&mut file, &mut buffer)?;
            if size == 0 {
                break;
            }
            whole.update(&buffer[..size]);
            let piece = hex::encode(Sha256::digest(&buffer[..size]));
            pieces.push((piece, u32::try_from(size)?));
        }
        items.push(Item {
            path: path.clone(),
            sha256: hex::encode(whole.finalize()),
            executable: *executable,
            pieces,
        });
    }
    items.sort_by(|a, b| a.path.cmp(&b.path));
    let bytes = serde_json::to_vec(&Stored {
        package: 1,
        about,
        files: items,
    })?;
    debug_assert!(bytes.starts_with(MAGIC));
    Ok(bytes)
}

fn fill(file: &mut File, buffer: &mut [u8]) -> Result<usize> {
    let mut size = 0;
    while size < buffer.len() {
        match file.read(&mut buffer[size..]) {
            Ok(0) => break,
            Ok(count) => size += count,
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(size)
}

pub fn about(bytes: &[u8]) -> Result<About> {
    Ok(serde_json::from_slice::<Stored>(bytes)?.about)
}

pub(super) fn parse(bytes: &[u8]) -> Result<Manifest> {
    let stored: Stored = serde_json::from_slice(bytes)?;
    let mut chunks: HashMap<Guid, Chunk> = HashMap::new();
    let mut files = Vec::with_capacity(stored.files.len());
    for file in stored.files {
        let mut parts = Vec::with_capacity(file.pieces.len());
        for (hash, size) in file.pieces {
            let hash = digest(&hash)?;
            let guid = guid(&hash);
            chunks.entry(guid).or_insert(Chunk {
                guid,
                rolling_hash: 0,
                hash: Some(FileHash::Sha256(hash)),
                group: 0,
                window_size: size,
                file_size: u64::from(size),
            });
            parts.push(ChunkPart {
                guid,
                offset: 0,
                size,
            });
        }
        files.push(FileEntry {
            path: file.path,
            symlink_target: String::new(),
            hash: FileHash::Sha256(digest(&file.sha256)?),
            executable: file.executable,
            install_tags: Vec::new(),
            parts,
        });
    }
    let mut chunks: Vec<Chunk> = chunks.into_values().collect();
    chunks.sort_by_key(|chunk| chunk.guid.0);
    Ok(Manifest {
        store: Store::Package,
        app_name: stored.about.upload.to_string(),
        build_version: stored.about.version,
        launch_exe: stored.about.launch_exe,
        chunks,
        files,
        ..Manifest::default()
    })
}

fn digest(text: &str) -> Result<[u8; 32]> {
    let mut bytes = [0; 32];
    hex::decode_to_slice(text, &mut bytes).context(tr!("a lista de arquivos está corrompida"))?;
    Ok(bytes)
}

fn guid(hash: &[u8; 32]) -> Guid {
    Guid(
        [0, 4, 8, 12]
            .map(|at| u32::from_be_bytes([hash[at], hash[at + 1], hash[at + 2], hash[at + 3]])),
    )
}
