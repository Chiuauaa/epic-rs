//! Traz os saves da nuvem para o PC sem arriscar os que já estão nele.

mod shared;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

use anyhow::{Context, Result, bail, ensure};
use chrono::{Local, NaiveDateTime, Utc};
use reqwest::Client;
use serde::{Deserialize, Serialize};

use crate::i18n::tr;
use crate::{
    api::saves::{self as api, CloudFiles},
    download::chunk,
    manifest::{Guid, Manifest, sha1},
    pack::{Label, pack},
    storage, sys,
};

pub const VERSION_FORMAT: &str = "%Y.%m.%d-%H.%M.%S";
/// Teto para os jogos que não declaram um, e para não encher a memória.
const MAX_SIZE_MB: u64 = 1000;

/// O que o jogo declara na loja sobre os próprios saves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rules {
    /// Por exemplo, `{AppData}/../LocalLow/Estúdio/Jogo/`.
    pub folder: String,
    pub include: String,
    pub exclude: String,
    /// Pasta no macOS; só é repetida no que enviamos.
    pub mac_folder: String,
    pub max_size_mb: Option<u64>,
}

/// A quem pertencem os saves, para o envio.
pub struct Owner<'a> {
    pub access_token: &'a str,
    pub base: &'a str,
    pub namespace: &'a str,
    pub catalog_item_id: &'a str,
    pub app_name: &'a str,
    pub account_id: &'a str,
}

/// Caminho relativo → SHA-1 em hexadecimal.
type Contents = BTreeMap<String, String>;

/// Última sincronização desta conta.
#[derive(Serialize, Deserialize)]
struct Synced {
    version: String,
    contents: Contents,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// A nuvem não tem saves deste jogo.
    NoCloud,
    UpToDate,
    /// Pode baixar sem perder nada.
    CloudNewer,
    /// Há progresso no PC que não está na nuvem; pode enviar sem esconder nada.
    LocalNewer,
    /// Os dois mudaram, ou nunca foram comparados.
    Conflict,
}

/// Saves de um jogo numa conta.
pub struct Saves {
    folder: PathBuf,
    rules: Rules,
    /// Pasta desta conta para este jogo; com o Proton, é também a do ambiente.
    prefix: PathBuf,
    account: String,
    /// Outras contas usam a mesma pasta de saves.
    shared: bool,
}

impl Saves {
    pub fn new(rules: Rules, prefix: &Path, game_dir: &Path, account_id: &str) -> Result<Self> {
        let own_folder = rules.folder.to_ascii_lowercase().contains(ACCOUNT_MARK);
        Ok(Self {
            folder: resolve_folder(&rules.folder, prefix, game_dir, account_id)?,
            rules,
            prefix: prefix.to_owned(),
            account: account_id.to_owned(),
            shared: cfg!(windows) && !own_folder,
        })
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// Última alteração nos saves do PC.
    pub fn modified(&self) -> Result<Option<SystemTime>> {
        let mut latest = None;
        let folder = self.current()?;
        for path in self.scan()?.keys() {
            latest = latest.max(Some(fs::metadata(folder.join(path))?.modified()?));
        }
        Ok(latest)
    }

    /// Compara o PC com a versão mais nova da nuvem. Não altera nada.
    pub async fn compare(&self, http: &Client, cloud: &CloudFiles) -> Result<State> {
        let local = self.scan()?;
        // Numa pasta dividida não há como saber de que conta é o progresso.
        let local_newer = if self.is_shared(&local)? {
            State::Conflict
        } else {
            State::LocalNewer
        };
        let Some(latest) = cloud.versions().pop() else {
            return Ok(if local.is_empty() {
                State::NoCloud
            } else {
                local_newer
            });
        };
        if local.is_empty() {
            return Ok(State::CloudNewer);
        }
        if let Some(synced) = self.synced()? {
            match (local == synced.contents, latest == synced.version) {
                (true, true) => return Ok(State::UpToDate),
                (true, false) => return Ok(State::CloudNewer),
                (false, true) => return Ok(local_newer),
                (false, false) => {}
            }
        }
        let manifest = Manifest::parse(&cloud.manifest(http, &latest).await?)?;
        let remote: HashMap<String, String> = manifest
            .files
            .iter()
            .map(|file| (file.path.to_lowercase(), hex::encode(file.hash)))
            .collect();
        let same = remote.len() == local.len()
            && local
                .iter()
                .all(|(path, hash)| remote.get(&path.to_lowercase()) == Some(hash));
        if !same {
            return Ok(State::Conflict);
        }
        self.remember(latest, local)?;
        Ok(State::UpToDate)
    }

    /// Põe no PC a versão mais nova da nuvem. Devolve a pasta com a cópia dos
    /// saves anteriores, se havia algum.
    pub async fn download(&self, http: &Client, cloud: &CloudFiles) -> Result<Option<PathBuf>> {
        self.activate()?;
        let latest = cloud.versions().pop().context(tr!("a nuvem está vazia"))?;
        let manifest = Manifest::parse(&cloud.manifest(http, &latest).await?)?;
        // Tudo é baixado e conferido antes de tocar nos saves atuais.
        let staging = tempfile::Builder::new()
            .prefix("saves-")
            .tempdir_in(&self.prefix)?;
        fetch_files(http, cloud, &manifest, staging.path()).await?;

        let local = self.scan()?;
        let backup = self.copy_away(&self.folder, &local, &self.account)?;
        let modified = NaiveDateTime::parse_from_str(&latest, VERSION_FORMAT)
            .map_or_else(|_| SystemTime::now(), |date| date.and_utc().into());
        let mut present = HashSet::new();
        for (index, file) in manifest.files.iter().enumerate() {
            present.insert(file.path.to_lowercase());
            let target = match_case(&self.folder, file.path.split('/'));
            fs::create_dir_all(target.parent().context(tr!("caminho sem pasta"))?)?;
            let staged = staging.path().join(index.to_string());
            File::options()
                .write(true)
                .open(&staged)?
                .set_modified(modified)?;
            storage::relocate(&staged, &target)
                .with_context(|| tr!("não consegui gravar {}", target.display()))?;
        }
        // Saves apagados em outro PC. Os que nunca foram sincronizados ficam.
        for path in self
            .synced()?
            .map(|synced| synced.contents)
            .unwrap_or_default()
            .keys()
        {
            if local.contains_key(path) && !present.contains(&path.to_lowercase()) {
                fs::remove_file(self.folder.join(path))?;
            }
        }
        self.remember(latest, self.scan()?)?;
        Ok(backup)
    }

    /// Envia os saves do PC como uma versão nova. As anteriores continuam lá.
    pub async fn upload(&self, http: &Client, owner: &Owner<'_>) -> Result<String> {
        self.activate()?;
        let local = self.scan()?;
        ensure!(!local.is_empty(), tr!("não há saves no PC para enviar"));
        let limit = self
            .rules
            .max_size_mb
            .unwrap_or(MAX_SIZE_MB)
            .min(MAX_SIZE_MB);
        let mut files = Vec::with_capacity(local.len());
        let mut total = 0;
        for (path, hash) in &local {
            let content = fs::read(self.folder.join(path))?;
            ensure!(
                hex::encode(sha1(&content)) == *hash,
                tr!("{path} mudou durante a leitura; o jogo ainda está aberto?")
            );
            total += content.len() as u64;
            ensure!(
                total <= limit * 1_000_000,
                tr!("os saves passam do limite de {limit} MB")
            );
            files.push((path.clone(), content));
        }
        let version = Utc::now().format(VERSION_FORMAT).to_string();
        let list = || {
            api::list(
                http,
                owner.access_token,
                owner.base,
                owner.account_id,
                owner.app_name,
            )
        };
        if let Some(latest) = list().await?.versions().pop() {
            ensure!(
                latest < version,
                tr!("a nuvem tem um save com data futura ({latest}); confira o relógio")
            );
        }

        let mut fields = vec![("CloudSaveFolder".to_owned(), self.rules.folder.clone())];
        if !self.rules.mac_folder.is_empty() {
            fields.push((
                "CloudSaveFolder_Mac".to_owned(),
                self.rules.mac_folder.clone(),
            ));
        }
        let package = pack(
            &files,
            &Label {
                name: format!(
                    "{}:{}:{}:{}",
                    owner.namespace, owner.catalog_item_id, owner.app_name, owner.account_id
                ),
                version: &version,
                fields: &fields,
            },
            random_guid,
        )?;
        // Confere o pacote como quem vai baixá-lo.
        let manifest = Manifest::parse(&package.manifest)?;
        let mut upload = Vec::with_capacity(package.chunks.len() + 1);
        for (info, bytes) in package.chunks {
            chunk::open(&bytes, &info)?;
            upload.push((chunk::path(manifest.version, &info)?, bytes));
        }
        // O manifest vai por último: sem ele, um envio interrompido não aparece.
        upload.push((format!("manifests/{version}.manifest"), package.manifest));
        api::upload(
            http,
            owner.access_token,
            owner.base,
            owner.account_id,
            owner.app_name,
            upload,
        )
        .await?;

        // Baixa de volta: só conta como enviado o que a nuvem devolve igual.
        let cloud = list().await?;
        ensure!(
            cloud.versions().last() == Some(&version),
            tr!("a nuvem não mostrou a versão enviada")
        );
        let returned = Manifest::parse(&cloud.manifest(http, &version).await?)?;
        ensure!(
            returned == manifest,
            tr!("a nuvem guardou um save diferente")
        );
        let check = tempfile::Builder::new()
            .prefix("saves-")
            .tempdir_in(&self.prefix)?;
        fetch_files(http, &cloud, &returned, check.path()).await?;
        self.remember(version.clone(), local)?;
        Ok(version)
    }

    /// Os saves ficam na pasta do jogo e outra conta também joga por ela?
    fn is_shared(&self, local: &Contents) -> Result<bool> {
        if self.shared {
            return self.is_doubtful(local);
        }
        if self.folder.starts_with(&self.prefix) {
            return Ok(false);
        }
        let games = self.prefix.parent().context(tr!("prefixo inválido"))?;
        for entry in fs::read_dir(games)? {
            let path = entry?.path();
            if path != self.prefix && path.join("system.reg").exists() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Copia saves que vão sair de `folder` para a pasta de cópias da conta.
    fn copy_away(&self, folder: &Path, files: &Contents, account: &str) -> Result<Option<PathBuf>> {
        if files.is_empty() {
            return Ok(None);
        }
        let root = self.prefix.with_file_name(format!("{account}-copias"));
        fs::create_dir_all(&root)?;
        let base = Local::now().format("%Y-%m-%d_%H-%M-%S").to_string();
        let mut backup = root.join(&base);
        let mut number = 1;
        // Nunca mistura duas cópias na mesma pasta.
        while let Err(error) = fs::create_dir(&backup) {
            ensure!(error.kind() == ErrorKind::AlreadyExists, error);
            number += 1;
            backup = root.join(format!("{base}_{number}"));
        }
        self.copy_files(folder, files, &backup)?;
        Ok(Some(backup))
    }

    fn copy_files(&self, from: &Path, files: &Contents, to: &Path) -> Result<()> {
        for path in files.keys() {
            let target = to.join(path);
            fs::create_dir_all(target.parent().context(tr!("caminho sem pasta"))?)?;
            fs::copy(from.join(path), &target)
                .with_context(|| tr!("não consegui copiar {path}; nada foi alterado"))?;
        }
        Ok(())
    }

    /// Conteúdo atual dos saves desta conta no PC.
    fn scan(&self) -> Result<Contents> {
        self.scan_in(&self.current()?)
    }

    fn scan_in(&self, root: &Path) -> Result<Contents> {
        files_in(root, |path| self.rules.accept(path))
    }

    fn state_path(&self) -> PathBuf {
        self.prefix.join("epic-rs-saves.json")
    }

    fn synced(&self) -> Result<Option<Synced>> {
        // Ilegível vale como nunca sincronizado, o caso mais cauteloso.
        Ok(storage::read_private(&self.state_path())?
            .and_then(|bytes| serde_json::from_slice(&bytes).ok()))
    }

    fn remember(&self, version: String, contents: Contents) -> Result<()> {
        if self.is_active()? {
            self.claim(contents.clone())?;
        }
        // Não usa `write_private`, que restringiria a pasta do Proton inteira.
        let mut file = tempfile::NamedTempFile::new_in(&self.prefix)?;
        serde_json::to_writer_pretty(&mut file, &Synced { version, contents })?;
        file.flush()?;
        storage::persist(file, &self.state_path())
    }
}

impl Rules {
    /// Este arquivo faz parte dos saves?
    fn accept(&self, path: &str) -> bool {
        let matches = |list: &str| {
            let path = path.to_lowercase();
            list.split(',')
                .map(|pattern| pattern.trim().to_lowercase().replace('\\', "/"))
                .filter(|pattern| !pattern.is_empty())
                .any(|pattern| match pattern.strip_suffix('/') {
                    Some(folder) => path
                        .strip_prefix(folder)
                        .is_some_and(|rest| rest.starts_with('/')),
                    None => {
                        glob(pattern.as_bytes(), path.as_bytes())
                            || path
                                .split('/')
                                .any(|part| glob(pattern.as_bytes(), part.as_bytes()))
                    }
                })
        };
        (self.include.trim().is_empty() || matches(&self.include)) && !matches(&self.exclude)
    }
}

/// Conteúdo dos arquivos de uma pasta e das de dentro dela. Vazio se não existe.
fn files_in(root: &Path, accept: impl Fn(&str) -> bool) -> Result<Contents> {
    let mut found = Contents::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        let entries = match fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(error).with_context(|| tr!("não consegui ler {}", folder.display()));
            }
        };
        for entry in entries {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                folders.push(entry.path());
            } else if kind.is_file() {
                let path = entry.path();
                let relative = path
                    .strip_prefix(root)?
                    .to_str()
                    .with_context(|| tr!("nome inválido: {}", path.display()))?;
                let relative = match cfg!(windows) {
                    true => relative.replace('\\', "/"),
                    false => relative.to_owned(),
                };
                if accept(&relative) {
                    found.insert(relative, hex::encode(sha1(&fs::read(&path)?)));
                }
            }
        }
    }
    Ok(found)
}

fn random_guid() -> Result<Guid> {
    let mut bytes = [0; 16];
    sys::random(&mut bytes)?;
    let (words, _) = bytes.as_chunks::<4>();
    Ok(Guid(
        [0, 1, 2, 3].map(|index| u32::from_le_bytes(words[index])),
    ))
}

/// Curinga simples, com `*` e `?`.
fn glob(pattern: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0, 0);
    let mut star = None;
    while t < text.len() {
        match pattern.get(p) {
            Some(b'*') => {
                star = Some((p, t));
                p += 1;
            }
            Some(&c) if c == b'?' || c == text[t] => {
                p += 1;
                t += 1;
            }
            _ => match star {
                Some((star_p, star_t)) => {
                    star = Some((star_p, star_t + 1));
                    p = star_p + 1;
                    t = star_t + 1;
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|c| *c == b'*')
}

/// Baixa os arquivos do manifest para `dir`, com o número de cada um como nome.
async fn fetch_files(
    http: &Client,
    cloud: &CloudFiles,
    manifest: &Manifest,
    dir: &Path,
) -> Result<()> {
    let mut last: Option<(Guid, Vec<u8>)> = None;
    for (index, file) in manifest.files.iter().enumerate() {
        ensure!(file.symlink_target.is_empty(), tr!("save com atalho"));
        let path = dir.join(index.to_string());
        let mut output = File::create(&path)?;
        for part in &file.parts {
            if last.as_ref().is_none_or(|(guid, _)| *guid != part.guid) {
                let info = manifest
                    .chunks
                    .iter()
                    .find(|info| info.guid == part.guid)
                    .context(tr!("o save cita um pedaço que não existe"))?;
                last = Some((part.guid, cloud.chunk(http, manifest.version, info).await?));
            }
            let start = part.offset as usize;
            let content = last
                .as_ref()
                .and_then(|(_, data)| data.get(start..start + part.size as usize))
                .context(tr!("o save veio cortado"))?;
            output.write_all(content)?;
        }
        output.sync_all()?;
        if !file.hash.matches(&fs::read(&path)?) {
            bail!(tr!("{:?} veio corrompido da nuvem", file.path));
        }
    }
    Ok(())
}

/// Pasta do Windows em que a declarada na loja começa, e as partes dela que `..`
/// pode desfazer.
#[cfg(unix)]
fn user_folder(root: &str, prefix: &Path) -> Result<Option<(PathBuf, Vec<String>)>> {
    let parts: &[&str] = match root {
        "{appdata}" => &["AppData", "Local"],
        "{userdir}" => &["Documents"],
        "{usersavedgames}" => &["Saved Games"],
        _ => return Ok(None),
    };
    let parts = parts.iter().map(|part| (*part).to_owned()).collect();
    Ok(Some((prefix.join("drive_c/users/steamuser"), parts)))
}

#[cfg(windows)]
fn user_folder(root: &str, _prefix: &Path) -> Result<Option<(PathBuf, Vec<String>)>> {
    use sys::UserFolder;
    let (folder, levels) = match root {
        // Alguns jogos saem de `Local` para `LocalLow`.
        "{appdata}" => (UserFolder::LocalAppData, 2),
        "{userdir}" => (UserFolder::Documents, 1),
        "{usersavedgames}" => (UserFolder::SavedGames, 1),
        _ => return Ok(None),
    };
    let mut base = sys::user_folder(folder)?;
    let mut parts = Vec::new();
    for _ in 0..levels {
        let Some(name) = base.file_name().and_then(|name| name.to_str()) else {
            break;
        };
        parts.insert(0, name.to_owned());
        base.pop();
    }
    Ok(Some((base, parts)))
}

/// Traduz a pasta declarada na loja para a pasta real: com o Proton, dentro dele.
pub fn resolve_folder(
    template: &str,
    prefix: &Path,
    game_dir: &Path,
    account_id: &str,
) -> Result<PathBuf> {
    let template = template.replace('\\', "/");
    let mut pieces = template.split('/').filter(|piece| !piece.is_empty());
    let root = pieces.next().unwrap_or_default().to_lowercase();
    let (base, mut parts) = match user_folder(&root, prefix)? {
        Some(found) => found,
        None if root == "{installdir}" => (game_dir.to_owned(), Vec::new()),
        None => bail!(tr!("não sei onde fica a pasta de saves {template:?}")),
    };
    // No Windows a pasta é a de verdade: nada menos que uma subpasta dela.
    let start = if cfg!(windows) {
        parts.len()
    } else {
        parts.len().min(1)
    };
    for piece in pieces {
        match piece {
            "." => {}
            ".." => {
                parts
                    .pop()
                    .with_context(|| tr!("pasta de saves inválida: {template:?}"))?;
            }
            _ => parts.push(replace_account(piece, account_id)),
        }
    }
    ensure!(
        parts.len() > start
            && parts.iter().all(|part| {
                !part.contains(['{', '\0']) && (!cfg!(windows) || sys::is_windows_name(part))
            }),
        tr!("pasta de saves inválida: {template:?}")
    );
    let folder = match_case(&base, parts.iter().map(String::as_str));
    // Um atalho no caminho poderia levar a gravação para fora.
    let existing = folder.ancestors().find(|path| path.exists());
    if let (Some(existing), Ok(base)) = (existing, base.canonicalize()) {
        ensure!(
            existing.canonicalize()?.starts_with(&base),
            tr!("a pasta de saves aponta para fora do jogo")
        );
    }
    Ok(folder)
}

/// Na pasta declarada, o lugar do id da conta.
const ACCOUNT_MARK: &str = "{epicid}";

fn replace_account(piece: &str, account_id: &str) -> String {
    match piece.to_ascii_lowercase().find(ACCOUNT_MARK) {
        Some(start) => format!(
            "{}{account_id}{}",
            &piece[..start],
            &piece[start + ACCOUNT_MARK.len()..]
        ),
        None => piece.to_owned(),
    }
}

/// Segue as partes aproveitando nomes que já existem com outras maiúsculas.
pub fn match_case<'a>(base: &Path, parts: impl IntoIterator<Item = &'a str>) -> PathBuf {
    parts.into_iter().fold(base.to_owned(), |folder, part| {
        let exact = folder.join(part);
        if exact.exists() {
            return exact;
        }
        fs::read_dir(&folder)
            .into_iter()
            .flatten()
            .flatten()
            .find(|entry| entry.file_name().to_string_lossy().to_lowercase() == part.to_lowercase())
            .map_or(exact, |entry| entry.path())
    })
}
