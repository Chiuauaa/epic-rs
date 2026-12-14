//! Empacota saves no formato do launcher oficial: um manifest binário e chunks de
//! 1 MiB, com os arquivos em sequência e o resto do último chunk preenchido com zeros.

use std::io::Write;

use anyhow::{Context, Result, ensure};
use flate2::{Compression, Crc, write::ZlibEncoder};

use crate::i18n::tr;
use crate::manifest::{Chunk, ChunkPart, Guid, sha1};

const WINDOW: usize = 1024 * 1024;
const FEATURE_LEVEL: u32 = 17;

/// Identificação que vai no manifest.
pub struct Label<'a> {
    /// `namespace:item:jogo:conta`.
    pub name: String,
    /// Data em UTC, que também é o nome do arquivo.
    pub version: &'a str,
    pub fields: &'a [(String, String)],
}

pub struct Package {
    /// Manifest completo, pronto para enviar.
    pub manifest: Vec<u8>,
    /// Cada chunk com a descrição que define o caminho dele.
    pub chunks: Vec<(Chunk, Vec<u8>)>,
}

pub fn pack(
    files: &[(String, Vec<u8>)],
    label: &Label<'_>,
    mut new_guid: impl FnMut() -> Result<Guid>,
) -> Result<Package> {
    ensure!(!files.is_empty(), tr!("não há saves para empacotar"));
    let mut chunks = Vec::new();
    let mut window = Vec::with_capacity(WINDOW);
    let mut guid = new_guid()?;
    let mut parts: Vec<Vec<ChunkPart>> = Vec::with_capacity(files.len());
    for (_, content) in files {
        let mut list = Vec::new();
        let mut rest = content.as_slice();
        while !rest.is_empty() {
            if window.len() == WINDOW {
                chunks.push(seal(guid, &mut window)?);
                guid = new_guid()?;
            }
            let (now, later) = rest.split_at(rest.len().min(WINDOW - window.len()));
            list.push(ChunkPart {
                guid,
                offset: u32::try_from(window.len())?,
                size: u32::try_from(now.len())?,
            });
            window.extend(now);
            rest = later;
        }
        parts.push(list);
    }
    if !window.is_empty() {
        chunks.push(seal(guid, &mut window)?);
    }

    let mut body = Vec::new();
    section(&mut body, &meta(label)?)?;
    section(&mut body, &chunk_list(&chunks)?)?;
    section(&mut body, &file_list(files, &parts)?)?;
    section(&mut body, &custom_fields(label.fields)?)?;
    let stored = compress(&body)?;
    let mut manifest = Vec::new();
    for value in [0x44BE_C00C, 41, len(&body)?, len(&stored)?] {
        manifest.extend(u32::to_le_bytes(value));
    }
    manifest.extend(sha1(&body));
    manifest.push(1);
    manifest.extend(FEATURE_LEVEL.to_le_bytes());
    manifest.extend(stored);
    Ok(Package { manifest, chunks })
}

/// Fecha um chunk e esvazia `window`.
fn seal(guid: Guid, window: &mut Vec<u8>) -> Result<(Chunk, Vec<u8>)> {
    window.resize(WINDOW, 0);
    let hash = sha1(window);
    let rolling_hash = rolling_hash(window);
    let stored = compress(window)?;
    window.clear();

    const HEADER: u32 = 66;
    let mut bytes = Vec::with_capacity(HEADER as usize + stored.len());
    for value in [0xB1FE_3AA2, 3, HEADER, len(&stored)?] {
        bytes.extend(u32::to_le_bytes(value));
    }
    put_guid(&mut bytes, guid);
    bytes.extend(rolling_hash.to_le_bytes());
    bytes.push(1);
    bytes.extend(hash);
    // Traz os dois hashes, o contínuo e o SHA-1.
    bytes.push(3);
    bytes.extend(u32::try_from(WINDOW)?.to_le_bytes());
    bytes.extend(stored);

    let chunk = Chunk {
        guid,
        rolling_hash,
        hash: Some(hash.into()),
        group: group(guid),
        window_size: u32::try_from(WINDOW)?,
        file_size: bytes.len() as u64,
    };
    Ok((chunk, bytes))
}

/// A pasta do chunk no servidor sai do CRC-32 do identificador.
fn group(guid: Guid) -> u8 {
    let mut bytes = Vec::new();
    put_guid(&mut bytes, guid);
    let mut crc = Crc::new();
    crc.update(&bytes);
    (crc.sum() % 100) as u8
}

fn rolling_hash(data: &[u8]) -> u64 {
    const POLYNOMIAL: u64 = 0xC96C_5795_D787_0F42;
    let table: [u64; 256] = std::array::from_fn(|index| {
        (0..8).fold(index as u64, |value, _| {
            (value >> 1) ^ if value & 1 == 1 { POLYNOMIAL } else { 0 }
        })
    });
    data.iter().fold(0_u64, |state, byte| {
        state.rotate_left(1) ^ table[usize::from(*byte)]
    })
}

fn meta(label: &Label<'_>) -> Result<Vec<u8>> {
    let mut out = vec![0];
    out.extend(FEATURE_LEVEL.to_le_bytes());
    // Não é uma lista de arquivos avulsos; sem número de aplicativo.
    out.extend([0; 5]);
    text(&mut out, &label.name)?;
    text(&mut out, label.version)?;
    // Executável, argumentos e pré-requisitos, todos vazios.
    out.extend([0; 6 * 4]);
    Ok(out)
}

fn chunk_list(chunks: &[(Chunk, Vec<u8>)]) -> Result<Vec<u8>> {
    let mut out = vec![0];
    out.extend(len(chunks)?.to_le_bytes());
    for (chunk, _) in chunks {
        put_guid(&mut out, chunk.guid);
    }
    for (chunk, _) in chunks {
        out.extend(chunk.rolling_hash.to_le_bytes());
    }
    for (chunk, _) in chunks {
        out.extend(chunk.hash.context(tr!("chunk sem SHA-1"))?.as_ref());
    }
    out.extend(chunks.iter().map(|(chunk, _)| chunk.group));
    for (chunk, _) in chunks {
        out.extend(chunk.window_size.to_le_bytes());
    }
    for (chunk, _) in chunks {
        out.extend(chunk.file_size.to_le_bytes());
    }
    Ok(out)
}

fn file_list(files: &[(String, Vec<u8>)], parts: &[Vec<ChunkPart>]) -> Result<Vec<u8>> {
    let mut out = vec![0];
    out.extend(len(files)?.to_le_bytes());
    for (path, _) in files {
        text(&mut out, path)?;
    }
    // Destinos de atalho, todos vazios.
    out.extend(std::iter::repeat_n(0, files.len() * 4));
    for (_, content) in files {
        out.extend(sha1(content));
    }
    // Um byte de atributos e uma lista de etiquetas, ambos vazios.
    out.extend(std::iter::repeat_n(0, files.len()));
    out.extend(std::iter::repeat_n(0, files.len() * 4));
    for list in parts {
        out.extend(len(list)?.to_le_bytes());
        for part in list {
            let mut bytes = Vec::new();
            put_guid(&mut bytes, part.guid);
            bytes.extend(part.offset.to_le_bytes());
            bytes.extend(part.size.to_le_bytes());
            section(&mut out, &bytes)?;
        }
    }
    Ok(out)
}

fn custom_fields(fields: &[(String, String)]) -> Result<Vec<u8>> {
    let mut out = vec![0];
    out.extend(len(fields)?.to_le_bytes());
    for (key, _) in fields {
        text(&mut out, key)?;
    }
    for (_, value) in fields {
        text(&mut out, value)?;
    }
    Ok(out)
}

fn section(out: &mut Vec<u8>, content: &[u8]) -> Result<()> {
    out.extend((len(content)? + 4).to_le_bytes());
    out.extend(content);
    Ok(())
}

fn put_guid(out: &mut Vec<u8>, guid: Guid) {
    out.extend(guid.0.iter().flat_map(|part| part.to_le_bytes()));
}

/// Texto terminado em zero; com acentos vira UTF-16, marcado por tamanho negativo.
fn text(out: &mut Vec<u8>, value: &str) -> Result<()> {
    if value.is_empty() {
        out.extend([0; 4]);
    } else if value.is_ascii() {
        out.extend((i32::try_from(value.len())? + 1).to_le_bytes());
        out.extend(value.as_bytes());
        out.push(0);
    } else {
        let units: Vec<u16> = value.encode_utf16().chain([0]).collect();
        out.extend((-i32::try_from(units.len())?).to_le_bytes());
        out.extend(units.iter().flat_map(|unit| unit.to_le_bytes()));
    }
    Ok(())
}

fn compress(data: &[u8]) -> Result<Vec<u8>> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data)?;
    Ok(encoder.finish()?)
}

fn len<T>(items: &[T]) -> Result<u32> {
    u32::try_from(items.len()).context(tr!("grande demais para o formato"))
}
