//! Versão de um jogo da GOG. Lá a lista vem em vários arquivos, um por idioma e
//! complemento; aqui eles viram um só, que fica guardado com o jogo.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::{Chunk, ChunkPart, FileEntry, FileHash, Guid, Manifest, Store};
use crate::gog::build::{Check, File};
use crate::i18n::tr;

/// Começo do arquivo guardado, que o separa dos manifests da Epic.
pub const MAGIC: &[u8] = b"{\"gog\":1,";

#[derive(Serialize, Deserialize)]
struct Stored {
    gog: u8,
    product: String,
    build: String,
    version: String,
    #[serde(default)]
    launch_exe: String,
    #[serde(default)]
    launch_command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    dependencies: Vec<String>,
    files: Vec<File>,
}

/// O que identifica a versão e como abri-la.
#[derive(Debug, Clone, Default)]
pub struct About {
    pub product: String,
    pub build: String,
    pub version: String,
    pub launch_exe: String,
    pub launch_command: String,
    /// Componentes do Windows de que o jogo precisa.
    pub dependencies: Vec<String>,
}

/// Junta os arquivos escolhidos. Se dois depósitos trazem o mesmo arquivo, vale o
/// último: é assim que um idioma troca um arquivo comum.
pub fn join(about: About, files: impl IntoIterator<Item = File>) -> Result<Vec<u8>> {
    let mut chosen = BTreeMap::new();
    for file in files {
        // Só o instalador da GOG usa estes.
        if !file.is_support() {
            chosen.insert(file.path.to_lowercase(), file);
        }
    }
    let bytes = serde_json::to_vec(&Stored {
        gog: 1,
        product: about.product,
        build: about.build,
        version: about.version,
        launch_exe: about.launch_exe,
        launch_command: about.launch_command,
        dependencies: about.dependencies,
        files: chosen.into_values().collect(),
    })?;
    debug_assert!(bytes.starts_with(MAGIC));
    Ok(bytes)
}

pub fn parse(bytes: &[u8]) -> Result<Manifest> {
    let stored: Stored = serde_json::from_slice(bytes)?;
    let addons: BTreeSet<&String> = stored
        .files
        .iter()
        .filter_map(|f| f.addon.as_ref())
        .collect();
    let addons: Vec<String> = addons.into_iter().cloned().collect();
    let mut chunks: HashMap<Guid, Chunk> = HashMap::new();
    let mut files = Vec::with_capacity(stored.files.len());
    for file in stored.files {
        let hash = match file.check() {
            Some(Check::Md5(hash)) => FileHash::Md5(digest(hash)?),
            Some(Check::Sha256(hash)) => FileHash::Sha256(digest(hash)?),
            Some(Check::Empty) => {
                let empty = FileHash::Md5([0; 16]).checker();
                empty.finish()
            }
            None => anyhow::bail!(tr!("a GOG não disse como conferir {:?}", file.path)),
        };
        let mut parts = Vec::with_capacity(file.chunks.len());
        let group = match &file.addon {
            Some(addon) => addons.iter().position(|known| known == addon).unwrap_or(0) + 1,
            None => 0,
        };
        let group = u8::try_from(group)
            .ok()
            .context(tr!("a GOG respondeu num formato inesperado"))?;
        for chunk in &file.chunks {
            let guid = guid(&chunk.compressed_md5)?;
            let size = u32::try_from(chunk.size).context(tr!("chunk maior que o esperado"))?;
            let known = chunks.entry(guid).or_insert(Chunk {
                guid,
                rolling_hash: 0,
                hash: Some(FileHash::Md5(digest(&chunk.md5)?)),
                group,
                window_size: size,
                file_size: chunk.compressed_size,
            });
            // O que o jogo também traz sai dos servidores dele.
            known.group = known.group.min(group);
            ensure!(known.window_size == size, tr!("chunk com tamanho errado"));
            // Na GOG um pedaço inteiro entra de uma vez no arquivo.
            parts.push(ChunkPart {
                guid,
                offset: 0,
                size,
            });
        }
        files.push(FileEntry {
            symlink_target: String::new(),
            hash,
            executable: file.flags.iter().any(|flag| flag == "executable"),
            install_tags: Vec::new(),
            parts,
            path: file.path,
        });
    }
    let mut chunks: Vec<Chunk> = chunks.into_values().collect();
    // A ordem de um HashMap muda a cada execução.
    chunks.sort_by_key(|chunk| chunk.guid.0);
    Ok(Manifest {
        store: Store::Gog,
        app_name: stored.product,
        build_version: if stored.version.is_empty() {
            stored.build
        } else {
            stored.version
        },
        launch_exe: stored.launch_exe,
        launch_command: stored.launch_command,
        dependencies: stored.dependencies,
        addons,
        chunks,
        files,
        ..Manifest::default()
    })
}

fn digest<const N: usize>(text: &str) -> Result<[u8; N]> {
    let mut bytes = [0; N];
    hex::decode_to_slice(text, &mut bytes)
        .context(tr!("a lista de arquivos da GOG está corrompida"))?;
    Ok(bytes)
}

/// O MD5 comprimido tem o tamanho de um GUID e também identifica o pedaço.
fn guid(md5: &str) -> Result<Guid> {
    let value = u128::from_be_bytes(digest(md5)?);
    Ok(Guid([96, 64, 32, 0].map(|shift| (value >> shift) as u32)))
}
