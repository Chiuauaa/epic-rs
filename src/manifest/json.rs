//! Formato JSON, mais antigo. Os números vêm como texto: cada byte em três
//! dígitos decimais, do menos para o mais significativo.

use std::collections::HashMap;

use anyhow::{Context, Result, anyhow, ensure};
use serde::Deserialize;

use super::{Chunk, ChunkPart, FileEntry, FileHash, Guid, Manifest};
use crate::i18n::tr;

/// Este formato não informa o tamanho descomprimido; é sempre 1 MiB.
const WINDOW_SIZE: u32 = 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Root {
    manifest_file_version: String,
    #[serde(rename = "bIsFileData", default)]
    is_file_data: bool,
    app_name_string: String,
    build_version_string: String,
    #[serde(default)]
    launch_exe_string: String,
    #[serde(default)]
    launch_command: String,
    #[serde(default)]
    prereq_name: String,
    #[serde(default)]
    prereq_path: String,
    #[serde(default)]
    prereq_args: String,
    file_manifest_list: Vec<File>,
    chunk_hash_list: HashMap<String, String>,
    #[serde(default)]
    chunk_sha_list: HashMap<String, String>,
    data_group_list: HashMap<String, String>,
    chunk_filesize_list: HashMap<String, String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct File {
    filename: String,
    file_hash: String,
    #[serde(rename = "bIsUnixExecutable", default)]
    executable: bool,
    #[serde(default)]
    symlink_target: String,
    #[serde(default)]
    install_tags: Vec<String>,
    file_chunk_parts: Vec<Part>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Part {
    guid: String,
    offset: String,
    size: String,
}

pub fn parse(bytes: &[u8]) -> Result<Manifest> {
    let root: Root = serde_json::from_slice(bytes)?;
    ensure!(!root.is_file_data, tr!("jogo sem chunks não é suportado"));

    let mut chunks = root
        .chunk_hash_list
        .iter()
        .map(|(id, hash)| {
            let field = |list: &HashMap<String, String>, name: &str| {
                list.get(id)
                    .cloned()
                    .with_context(|| tr!("o chunk {id} não tem {name}"))
            };
            Ok(Chunk {
                guid: guid(id)?,
                rolling_hash: number(hash)?,
                hash: root
                    .chunk_sha_list
                    .get(id)
                    .map(|hash| hex20(hash).map(FileHash::Sha1))
                    .transpose()?,
                group: number(&field(&root.data_group_list, "grupo")?)?.try_into()?,
                window_size: WINDOW_SIZE,
                file_size: number(&field(&root.chunk_filesize_list, "tamanho")?)?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    // A ordem de um HashMap muda a cada execução.
    chunks.sort_by_key(|chunk| chunk.guid.0);

    let files = root
        .file_manifest_list
        .into_iter()
        .map(|file| {
            Ok(FileEntry {
                hash: blob(&file.file_hash)?
                    .try_into()
                    .map(FileHash::Sha1)
                    .map_err(|_| anyhow!(tr!("hash inválido em {:?}", file.filename)))?,
                path: file.filename,
                symlink_target: file.symlink_target,
                executable: file.executable,
                install_tags: file.install_tags,
                parts: file
                    .file_chunk_parts
                    .iter()
                    .map(|part| {
                        Ok(ChunkPart {
                            guid: guid(&part.guid)?,
                            offset: number(&part.offset)?.try_into()?,
                            size: number(&part.size)?.try_into()?,
                        })
                    })
                    .collect::<Result<_>>()?,
            })
        })
        .collect::<Result<_>>()?;

    Ok(Manifest {
        store: super::Store::Epic,
        version: number(&root.manifest_file_version)?.try_into()?,
        app_name: root.app_name_string,
        build_version: root.build_version_string,
        launch_exe: root.launch_exe_string,
        launch_command: root.launch_command,
        prereq_name: root.prereq_name,
        prereq_path: root.prereq_path,
        prereq_args: root.prereq_args,
        chunks,
        files,
        dependencies: Vec::new(),
        addons: Vec::new(),
    })
}

fn blob(text: &str) -> Result<Vec<u8>> {
    ensure!(
        text.len().is_multiple_of(3) && text.bytes().all(|byte| byte.is_ascii_digit()),
        tr!("número em formato inválido")
    );
    text.as_bytes()
        .as_chunks::<3>()
        .0
        .iter()
        .map(|digits| Ok(std::str::from_utf8(digits)?.parse()?))
        .collect()
}

fn number(text: &str) -> Result<u64> {
    let bytes = blob(text)?;
    ensure!(
        (1..=8).contains(&bytes.len()),
        tr!("número com tamanho inválido")
    );
    let mut padded = [0; 8];
    padded[..bytes.len()].copy_from_slice(&bytes);
    Ok(u64::from_le_bytes(padded))
}

fn guid(text: &str) -> Result<Guid> {
    let mut bytes = [0; 16];
    hex::decode_to_slice(text, &mut bytes).context(tr!("GUID inválido"))?;
    let value = u128::from_be_bytes(bytes);
    Ok(Guid([96, 64, 32, 0].map(|shift| (value >> shift) as u32)))
}

fn hex20(text: &str) -> Result<[u8; 20]> {
    let mut bytes = [0; 20];
    hex::decode_to_slice(text, &mut bytes).context(tr!("SHA-1 inválido"))?;
    Ok(bytes)
}
