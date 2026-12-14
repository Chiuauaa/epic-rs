//! O pacote de um jogo: baixar, abrir numa pasta provisória e achar o programa.

use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::{self, BufReader, Read, Seek, Write},
    path::{Component, Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, StatusCode, header};
use serde::{Deserialize, Serialize};
use tracing::debug;

use super::api::Upload;
use crate::i18n::tr;
use crate::{
    download::{
        install::{Progress, STAGED, check_free},
        limit::SPEED,
    },
    sys,
};

const ATTEMPTS: u32 = 5;
/// O que foi baixado, e de onde, na pasta de controle.
pub const PACKAGE: &str = "pacote";
pub const PACKAGE_INFO: &str = "pacote.json";

/// Programas que acompanham um jogo, mas não são ele.
const HELPERS: [&str; 14] = [
    "unins",
    "unitycrashhandler",
    "crashpad",
    "crashreport",
    "crashhandler",
    "vcredist",
    "vc_redist",
    "dxsetup",
    "dxwebsetup",
    "oalinst",
    "notification_helper",
    "chrome-sandbox",
    "dotnet",
    "ueprereq",
];

/// Um arquivo do pacote aberto. `path` usa `/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub path: String,
    pub kind: Kind,
    /// O pacote o marca como programa.
    marked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Windows,
    Linux,
    Script,
    Other,
}

impl Item {
    /// Precisa da permissão de executar no Linux.
    pub fn is_program(&self) -> bool {
        self.marked || matches!(self.kind, Kind::Linux | Kind::Script)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Info {
    upload: u64,
    revision: String,
    size: u64,
}

impl Info {
    fn of(upload: &Upload) -> Self {
        Self {
            upload: upload.id,
            revision: upload.revision.clone(),
            size: upload.size,
        }
    }
}

/// Pacote de um download interrompido, se houver.
pub fn started(control: &Path) -> Option<u64> {
    let bytes = fs::read(control.join(PACKAGE_INFO)).ok()?;
    Some(serde_json::from_slice::<Info>(&bytes).ok()?.upload)
}

/// Baixa o pacote para `control`, continuando de onde parou.
pub async fn download(
    http: &Client,
    url: &str,
    key: &str,
    upload: &Upload,
    control: &Path,
    on_progress: &(dyn Fn(Progress) + Sync),
) -> Result<()> {
    let (path, about) = (control.join(PACKAGE), control.join(PACKAGE_INFO));
    let info = Info::of(upload);
    let same = fs::read(&about)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Info>(&bytes).ok())
        .is_some_and(|saved| saved == info);
    if !same {
        clear(control)?;
        fs::write(&about, serde_json::to_vec(&info)?)?;
    }
    let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
    if upload.size > 0 {
        let done = file.metadata()?.len();
        check_free(control, upload.size.saturating_sub(done))?;
    }
    let mut failures = 0;
    loop {
        let before = file.metadata()?.len();
        let error = match receive(http, url, key, upload, &mut file, on_progress).await {
            Ok(()) => break,
            Err(error) => error,
        };
        debug!("o download do pacote parou: {error:#}");
        // Enquanto chega alguma coisa, vale insistir.
        failures = if file.metadata()?.len() > before {
            1
        } else {
            failures + 1
        };
        if failures == ATTEMPTS {
            return Err(error.context(tr!("não consegui baixar o pacote da itch.io")));
        }
        tokio::time::sleep(Duration::from_millis(500) * 2_u32.pow(failures)).await;
    }
    sys::flush_file(&path)?;
    Ok(())
}

/// Um pedido, até o fim do arquivo.
async fn receive(
    http: &Client,
    url: &str,
    key: &str,
    upload: &Upload,
    file: &mut File,
    on_progress: &(dyn Fn(Progress) + Sync),
) -> Result<()> {
    let mut done = file.metadata()?.len();
    if upload.size > 0 && done == upload.size {
        return Ok(());
    }
    if upload.size > 0 && done > upload.size {
        file.set_len(0)?;
        done = 0;
    }
    // O reqwest tira a chave quando o endereço leva a outro servidor.
    let mut request = http.get(url).bearer_auth(key);
    if done > 0 {
        request = request.header(header::RANGE, format!("bytes={done}-"));
    }
    let mut response = request
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(reqwest::Error::without_url)?;
    if response.status() != StatusCode::PARTIAL_CONTENT && done > 0 {
        file.set_len(0)?;
        done = 0;
    }
    let total = match upload.size {
        0 => done + response.content_length().unwrap_or(0),
        size => size,
    };
    on_progress(Progress { done, total });
    while let Some(part) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        SPEED.take(part.len()).await;
        file.write_all(&part)
            .context(tr!("não consegui gravar o pacote"))?;
        done += part.len() as u64;
        on_progress(Progress {
            done,
            total: total.max(done),
        });
    }
    ensure!(
        done == total || upload.size == 0,
        tr!("o pacote chegou incompleto")
    );
    Ok(())
}

/// Apaga o que sobrou de um pacote.
pub fn clear(control: &Path) -> Result<()> {
    for name in [PACKAGE, PACKAGE_INFO] {
        match fs::remove_file(control.join(name)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
    }
    match fs::remove_dir_all(control.join(STAGED)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

/// Abre o pacote em `control`, numa pasta provisória, e lista o que há nele.
/// `name` é como o arquivo se chama na loja, para os que são o próprio programa.
pub fn open(control: &Path, name: &str) -> Result<Vec<Item>> {
    let (package, dir) = (control.join(PACKAGE), control.join(STAGED));
    match fs::remove_dir_all(&dir) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    fs::create_dir_all(&dir)?;
    let mut out = Unpacked {
        dir,
        files: Vec::new(),
        links: Vec::new(),
    };
    let mut file = File::open(&package)?;
    let start = head(&mut file)?;
    match start.as_slice() {
        [b'P', b'K', 3 | 5, ..] => out.zip(file)?,
        [0x1F, 0x8B, ..] => out.tar(flate2::read::MultiGzDecoder::new(BufReader::new(file)))?,
        bytes if kind(bytes) != Kind::Other => {
            let name: String = name
                .chars()
                .filter(|c| !c.is_control() && !r#"/\:*?"<>|"#.contains(*c))
                .collect();
            let name = name.trim().trim_start_matches('.');
            let name = match (name, kind(bytes)) {
                ("", _) => "jogo.exe".to_owned(),
                (name, Kind::Windows) if !name.to_lowercase().ends_with(".exe") => {
                    format!("{name}.exe")
                }
                (name, _) => name.to_owned(),
            };
            out.save(PathBuf::from(name), &mut file, true)?;
        }
        bytes if is_tar(&package)? || bytes.starts_with(b"./") => out.tar(file)?,
        _ => bail!(tr!(
            "este pacote não é .zip nem .tar.gz, que são os que o epic-rs sabe abrir"
        )),
    }
    out.finish()
}

fn head(file: &mut File) -> Result<Vec<u8>> {
    let mut start = Vec::new();
    Read::take(&mut *file, 4).read_to_end(&mut start)?;
    file.rewind()?;
    Ok(start)
}

/// O tar tem a marca dele no meio do primeiro bloco.
fn is_tar(path: &Path) -> Result<bool> {
    let mut block = Vec::new();
    File::open(path)?.take(512).read_to_end(&mut block)?;
    Ok(block.get(257..262) == Some(b"ustar"))
}

fn kind(start: &[u8]) -> Kind {
    match start {
        [b'M', b'Z', ..] => Kind::Windows,
        [0x7F, b'E', b'L', b'F'] => Kind::Linux,
        [b'#', b'!', ..] => Kind::Script,
        _ => Kind::Other,
    }
}

struct Unpacked {
    dir: PathBuf,
    /// Caminho e se o pacote o marca como programa.
    files: Vec<(PathBuf, bool)>,
    /// Atalhos: onde ficam e para onde apontam, a partir da pasta do jogo.
    links: Vec<(PathBuf, PathBuf)>,
}

impl Unpacked {
    fn zip(&mut self, file: File) -> Result<()> {
        let damaged = || tr!("o pacote está corrompido");
        let mut archive = zip::ZipArchive::new(BufReader::new(file)).with_context(damaged)?;
        if let Some(size) = archive.decompressed_size() {
            // Cada arquivo existe duas vezes até a troca terminar.
            check_free(&self.dir, u64::try_from(size)?.saturating_mul(2))?;
        }
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).with_context(damaged)?;
            if entry.is_dir() {
                continue;
            }
            let path = entry
                .enclosed_name()
                .with_context(|| tr!("o pacote tem um caminho inválido: {:?}", entry.name()))?;
            if entry.is_symlink() {
                let mut target = String::new();
                entry.by_ref().take(4096).read_to_string(&mut target)?;
                self.link(path, Path::new(&target))?;
                continue;
            }
            let marked = entry.unix_mode().is_some_and(|mode| mode & 0o111 != 0);
            self.save(path, &mut entry, marked)?;
        }
        Ok(())
    }

    fn tar(&mut self, reader: impl Read) -> Result<()> {
        let damaged = || tr!("o pacote está corrompido");
        let mut archive = tar::Archive::new(reader);
        for entry in archive.entries().with_context(damaged)? {
            let mut entry = entry.with_context(damaged)?;
            let path = entry.path().with_context(damaged)?.into_owned();
            let kind = entry.header().entry_type();
            if kind.is_symlink() || kind.is_hard_link() {
                let target = entry.link_name().with_context(damaged)?;
                let target = target.with_context(damaged)?.into_owned();
                if kind.is_hard_link() {
                    // Este conta a partir da raiz do pacote.
                    self.links.push((clean(&path)?, clean(&target)?));
                } else {
                    self.link(clean(&path)?, &target)?;
                }
            } else if kind.is_file() {
                let marked = entry.header().mode().is_ok_and(|mode| mode & 0o111 != 0);
                self.save(path, &mut entry, marked)?;
            }
        }
        Ok(())
    }

    fn save(&mut self, path: PathBuf, content: &mut impl Read, marked: bool) -> Result<()> {
        let path = clean(&path)?;
        let real = self.dir.join(&path);
        fs::create_dir_all(real.parent().context(tr!("caminho sem pasta"))?)?;
        // Nunca segue nem troca o que já foi gravado.
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&real)
            .with_context(|| tr!("não consegui criar {}", real.display()))?;
        io::copy(content, &mut file)
            .with_context(|| tr!("não consegui gravar {}", path.display()))?;
        self.files.push((path, marked));
        Ok(())
    }

    fn link(&mut self, path: PathBuf, target: &Path) -> Result<()> {
        let mut real = path.parent().unwrap_or(Path::new("")).to_owned();
        for part in target.components() {
            let inside = match part {
                Component::Normal(name) => {
                    real.push(name);
                    true
                }
                Component::CurDir => true,
                Component::ParentDir => real.pop(),
                Component::RootDir | Component::Prefix(_) => false,
            };
            ensure!(
                inside,
                tr!("o pacote tem um caminho inválido: {:?}", target)
            );
        }
        self.links.push((path, real));
        Ok(())
    }

    /// Troca os atalhos por cópias: o resto do programa só cuida de arquivos.
    fn finish(mut self) -> Result<Vec<Item>> {
        let mut links = std::mem::take(&mut self.links);
        while !links.is_empty() {
            let before = links.len();
            for (path, target) in std::mem::take(&mut links) {
                let real = self.dir.join(&target);
                if real.is_file() {
                    let marked = self.files.iter().any(|(path, on)| *path == target && *on);
                    self.save(path, &mut File::open(real)?, marked)?;
                } else {
                    links.push((path, target));
                }
            }
            if links.len() == before {
                bail!(tr!(
                    "o pacote tem um atalho que o epic-rs não sabe instalar: {}",
                    links[0].0.display()
                ));
            }
        }
        let mut items = Vec::with_capacity(self.files.len());
        for (path, marked) in self.files {
            let start = head(&mut File::open(self.dir.join(&path))?)?;
            let parts: Vec<String> = path
                .components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect();
            items.push(Item {
                path: parts.join("/"),
                kind: kind(&start),
                marked,
            });
        }
        ensure!(!items.is_empty(), tr!("o pacote está vazio"));
        Ok(items)
    }
}

/// Só nomes comuns, sem `..` nem raiz.
fn clean(path: &Path) -> Result<PathBuf> {
    let invalid = || tr!("o pacote tem um caminho inválido: {:?}", path);
    let mut clean = PathBuf::new();
    for part in path.components() {
        match part {
            Component::Normal(name) => {
                // Um nome fora do UTF-8 não caberia na lista guardada.
                clean.push(name.to_str().with_context(invalid)?);
            }
            Component::CurDir => {}
            _ => bail!(invalid()),
        }
    }
    ensure!(clean.file_name().is_some(), invalid());
    Ok(clean)
}

/// Programas que podem ser o jogo: os menos fundos no pacote, sem os auxiliares. No
/// Linux, os feitos para ele têm preferência.
pub fn programs(items: &[Item], linux: bool) -> Vec<&Item> {
    let name = |item: &Item| {
        item.path
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_lowercase()
    };
    let native: Vec<&Item> = items
        .iter()
        .filter(|item| match item.kind {
            Kind::Linux => !name(item).contains(".so"),
            Kind::Script => name(item).ends_with(".sh") || !name(item).contains('.'),
            _ => false,
        })
        .collect();
    let windows: Vec<&Item> = items
        .iter()
        .filter(|item| item.kind == Kind::Windows && name(item).ends_with(".exe"))
        .collect();
    let found = match linux && !native.is_empty() {
        true => native,
        false => windows,
    };
    let is_helper = |item: &Item| HELPERS.iter().any(|helper| name(item).contains(helper));
    let games: Vec<&Item> = found
        .iter()
        .copied()
        .filter(|item| !is_helper(item))
        .collect();
    let found = if games.is_empty() { found } else { games };
    let depth = |item: &Item| item.path.matches('/').count();
    let top = found.iter().map(|item| depth(item)).min();
    let mut seen = HashSet::new();
    found
        .into_iter()
        .filter(|item| Some(depth(item)) == top && seen.insert(&item.path))
        .collect()
}
