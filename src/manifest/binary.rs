//! Formato binário: cabeçalho e corpo comprimido com zlib, tudo little-endian.
//!
//! O corpo tem seções em sequência; cada uma começa com o próprio tamanho, o que
//! permite pular campos de versões mais novas.

use std::io::Read;

use anyhow::{Context, Result, bail, ensure};
use flate2::read::ZlibDecoder;

use super::{Chunk, ChunkPart, FileEntry, FileHash, Guid, Manifest, sha1};
use crate::i18n::tr;

pub const MAGIC: [u8; 4] = 0x44BE_C00C_u32.to_le_bytes();

const COMPRESSED: u8 = 1;
const ENCRYPTED: u8 = 2;
const EXECUTABLE: u8 = 1 << 2;

pub fn parse(bytes: &[u8]) -> Result<Manifest> {
    let mut header = Reader(bytes);
    header.take(MAGIC.len())?;
    let header_size = header.u32()? as usize;
    let full_size = header.u32()?;
    let _compressed_size = header.u32()?;
    let expected: [u8; 20] = header.array()?;
    let storage = header.u8()?;
    let version = header.u32()?;
    let stored = bytes.get(header_size..).context(tr!("cabeçalho cortado"))?;

    ensure!(storage & ENCRYPTED == 0, tr!("manifest criptografado"));
    let mut inflated = Vec::new();
    let body = if storage & COMPRESSED != 0 {
        // O limite evita que um arquivo malicioso encha a memória.
        ZlibDecoder::new(stored)
            .take(u64::from(full_size) + 1)
            .read_to_end(&mut inflated)
            .context(tr!("não consegui descomprimir"))?;
        &inflated
    } else {
        stored
    };
    ensure!(body.len() == full_size as usize, tr!("tamanho não confere"));
    ensure!(sha1(body) == expected, tr!("o SHA-1 não confere"));

    let mut body = Reader(body);
    let mut manifest = Manifest {
        version,
        ..Manifest::default()
    };
    read_meta(&mut body.section()?, &mut manifest).context(tr!("seção de informações"))?;
    manifest.chunks = read_chunks(&mut body.section()?).context(tr!("seção de chunks"))?;
    manifest.files = read_files(&mut body.section()?).context(tr!("seção de arquivos"))?;
    Ok(manifest)
}

fn read_meta(reader: &mut Reader, manifest: &mut Manifest) -> Result<()> {
    let _section_version = reader.u8()?;
    let _feature_level = reader.u32()?;
    ensure!(reader.u8()? == 0, tr!("jogo sem chunks não é suportado"));
    let _app_id = reader.u32()?;
    manifest.app_name = reader.string()?;
    manifest.build_version = reader.string()?;
    manifest.launch_exe = reader.string()?;
    manifest.launch_command = reader.string()?;
    let _prereq_ids = reader.strings()?;
    manifest.prereq_name = reader.string()?;
    manifest.prereq_path = reader.string()?;
    manifest.prereq_args = reader.string()?;
    Ok(())
}

/// Os campos vêm em colunas: todos os GUIDs, depois todos os hashes etc.
fn read_chunks(reader: &mut Reader) -> Result<Vec<Chunk>> {
    let _section_version = reader.u8()?;
    let count = reader.count(16 + 8 + 20 + 1 + 4 + 8)?;
    let mut chunks = Vec::with_capacity(count);
    for _ in 0..count {
        chunks.push(Chunk {
            guid: reader.guid()?,
            rolling_hash: 0,
            hash: None,
            group: 0,
            window_size: 0,
            file_size: 0,
        });
    }
    for chunk in &mut chunks {
        chunk.rolling_hash = reader.u64()?;
    }
    for chunk in &mut chunks {
        chunk.hash = Some(FileHash::Sha1(reader.array()?));
    }
    for chunk in &mut chunks {
        chunk.group = reader.u8()?;
    }
    for chunk in &mut chunks {
        chunk.window_size = reader.u32()?;
    }
    for chunk in &mut chunks {
        chunk.file_size = reader.u64()?;
    }
    Ok(chunks)
}

/// Também em colunas. Depois dos trechos há campos opcionais que não usamos.
fn read_files(reader: &mut Reader) -> Result<Vec<FileEntry>> {
    let _section_version = reader.u8()?;
    let count = reader.count(4 + 4 + 20 + 1 + 4 + 4)?;
    let mut files = Vec::with_capacity(count);
    for _ in 0..count {
        files.push(FileEntry {
            path: reader.string()?,
            symlink_target: String::new(),
            hash: FileHash::Sha1([0; 20]),
            executable: false,
            install_tags: Vec::new(),
            parts: Vec::new(),
        });
    }
    for file in &mut files {
        file.symlink_target = reader.string()?;
    }
    for file in &mut files {
        file.hash = FileHash::Sha1(reader.array()?);
    }
    for file in &mut files {
        file.executable = reader.u8()? & EXECUTABLE != 0;
    }
    for file in &mut files {
        file.install_tags = reader.strings()?;
    }
    for file in &mut files {
        let count = reader.count(4 + 16 + 4 + 4)?;
        file.parts.reserve_exact(count);
        for _ in 0..count {
            let mut part = reader.section()?;
            file.parts.push(ChunkPart {
                guid: part.guid()?,
                offset: part.u32()?,
                size: part.u32()?,
            });
        }
    }
    Ok(files)
}

/// Lê em sequência e devolve erro, nunca pânico, se os dados acabarem.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        let (taken, rest) = self
            .0
            .split_at_checked(len)
            .context(tr!("os dados acabaram antes da hora"))?;
        self.0 = rest;
        Ok(taken)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.take(N)?.try_into()?)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.array()?))
    }

    fn guid(&mut self) -> Result<Guid> {
        Ok(Guid([self.u32()?, self.u32()?, self.u32()?, self.u32()?]))
    }

    /// Bloco precedido pelo tamanho, que inclui os 4 bytes do próprio tamanho.
    fn section(&mut self) -> Result<Reader<'a>> {
        let size = self.u32()? as usize;
        let size = size
            .checked_sub(4)
            .context(tr!("seção com tamanho inválido"))?;
        Ok(Reader(self.take(size)?))
    }

    /// Quantidade de itens, recusada se não couber no que resta dos dados.
    fn count(&mut self, min_item_size: usize) -> Result<usize> {
        let count = self.u32()? as usize;
        ensure!(
            count <= self.0.len() / min_item_size,
            tr!("quantidade de itens impossível: {count}")
        );
        Ok(count)
    }

    fn strings(&mut self) -> Result<Vec<String>> {
        let count = self.count(4)?;
        (0..count).map(|_| self.string()).collect()
    }

    /// Texto terminado em zero. Tamanho negativo significa UTF-16.
    fn string(&mut self) -> Result<String> {
        let len = self.u32()?.cast_signed();
        let chars = len.unsigned_abs() as usize;
        if len == 0 {
            return Ok(String::new());
        }
        let text = if len > 0 {
            String::from_utf8(self.take(chars)?.to_vec())?
        } else {
            let bytes = self.take(chars.checked_mul(2).context(tr!("texto longo demais"))?)?;
            let units: Vec<u16> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes(*pair))
                .collect();
            String::from_utf16(&units)?
        };
        match text.strip_suffix('\0') {
            Some(text) => Ok(text.to_owned()),
            None => bail!(tr!("texto sem terminador")),
        }
    }
}
