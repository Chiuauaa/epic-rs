//! Instalação, reparo e atualização, sempre com retomada.
//!
//! Cada chunk é gravado direto nos arquivos provisórios que o usam, dentro de
//! `<jogo>/.epic-rs/parcial`, e anotado num diário. Os arquivos só vão para o
//! lugar definitivo, todos juntos, depois de conferidos: até lá a versão anterior
//! continua inteira. Se o diário estiver adiantado em relação ao disco (queda de
//! energia), a conferência percebe e o arquivo é refeito.
//!
//! Na pasta de controle, `manifest` é a versão instalada e `novo` a que está
//! sendo baixada. `trocando` existe só enquanto os arquivos mudam de lugar.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs::{self, File, OpenOptions, TryLockError},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use futures_util::{StreamExt, stream};
use reqwest::Client;
use tracing::warn;

use super::chunk;
use crate::i18n::tr;
use crate::{
    itch,
    manifest::{Chunk, FileHash, Guid, Manifest, Store},
    storage, sys,
};

/// Pasta de controle dentro da pasta do jogo.
const CONTROL_DIR: &str = ".epic-rs";
/// Cada arquivo danificado é refeito nas rodadas seguintes.
const ROUNDS: usize = 3;
/// Pasta, na de controle, com os arquivos tirados de um pacote.
pub const STAGED: &str = "aberto";
/// Folga para metadados do sistema de arquivos.
const SPARE_SPACE: u64 = 256 * 1024 * 1024;

/// Dentro da pasta de controle, uma pasta destas por complemento instalado.
const ADDONS: &str = "complementos";

/// Etiquetas das partes escolhidas, da versão instalada e da que está sendo
/// baixada. Sem o arquivo, o jogo está inteiro.
const PARTS: &str = "partes";
const NEW_PARTS: &str = "partes-novo";

/// Onde uma instalação fica: a pasta do jogo e a de controle. Um complemento usa
/// a pasta do jogo dele, mas com controle próprio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    dir: PathBuf,
    control: PathBuf,
    addon: bool,
}

impl<P: AsRef<Path> + ?Sized> From<&P> for Place {
    fn from(dir: &P) -> Self {
        let dir = dir.as_ref().to_owned();
        Self {
            control: dir.join(CONTROL_DIR),
            dir,
            addon: false,
        }
    }
}

impl From<&Place> for Place {
    fn from(place: &Place) -> Self {
        place.clone()
    }
}

impl Place {
    pub fn addon(dir: &Path, app_name: &str) -> Result<Self> {
        ensure!(
            !app_name.is_empty()
                && !app_name.contains(['/', '\\', '\0'])
                && !app_name.starts_with('.'),
            tr!("código de complemento inválido: {app_name:?}")
        );
        Ok(Self {
            dir: dir.to_owned(),
            control: dir.join(CONTROL_DIR).join(ADDONS).join(app_name),
            addon: true,
        })
    }

    /// Cria a pasta de controle, se a do jogo puder ser usada, e a devolve.
    pub fn prepare(&self) -> Result<&Path> {
        let Self {
            dir,
            control,
            addon,
        } = self;
        if *addon {
            ensure!(
                Self::from(dir).control.join("manifest").exists(),
                tr!("instale o jogo antes do complemento")
            );
        } else if !control.is_dir() && !is_empty_or_missing(dir)? {
            bail!(tr!(
                "{} já existe e não foi criada pelo epic-rs; não vou mexer nela",
                dir.display()
            ));
        }
        fs::create_dir_all(control)
            .with_context(|| tr!("não consegui criar {}", control.display()))?;
        Ok(control)
    }

    /// O jogo e os complementos instalados na mesma pasta, menos este.
    fn neighbors(&self) -> Result<Vec<Self>> {
        let game = Self::from(&self.dir);
        let mut found = Vec::new();
        for entry in fs::read_dir(game.control.join(ADDONS))
            .into_iter()
            .flatten()
        {
            let control = entry?.path();
            if control.is_dir() {
                found.push(Self {
                    dir: self.dir.clone(),
                    control,
                    addon: true,
                });
            }
        }
        found.push(game);
        found.retain(|place| place.control != self.control);
        Ok(found)
    }

    /// Arquivos que também são de outro conteúdo da pasta, em minúsculas.
    fn shared(&self) -> Result<HashSet<String>> {
        let mut shared = HashSet::new();
        for place in self.neighbors()? {
            if let Some(manifest) = place.installed()? {
                shared.extend(place.paths(&manifest)?.iter().map(|path| lower(path)));
            }
        }
        Ok(shared)
    }

    fn installed(&self) -> Result<Option<Manifest>> {
        self.read("manifest", PARTS)
    }

    /// Um manifest da pasta de controle, só com as partes escolhidas para ele.
    fn read(&self, manifest: &str, parts: &str) -> Result<Option<Manifest>> {
        let Some(bytes) = read_if_exists(&self.control.join(manifest))? else {
            return Ok(None);
        };
        let mut manifest = Manifest::parse(&bytes)?;
        if let Some(tags) = read_tags(&self.control.join(parts))? {
            manifest.keep(&tags);
        }
        Ok(Some(manifest))
    }

    /// Caminhos no disco. Um complemento segue a grafia das pastas do jogo.
    fn paths(&self, manifest: &Manifest) -> Result<Vec<PathBuf>> {
        let mut folders = HashMap::new();
        if self.addon
            && let Some(game) = Self::from(&self.dir).installed()?
        {
            paths_in(&mut folders, &game)?;
        }
        paths_in(&mut folders, manifest)
    }
}

fn lower(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

pub struct Source<'a> {
    pub http: &'a Client,
    /// Endereços equivalentes, sem a barra final.
    pub servers: &'a [String],
    /// Os dos complementos da GOG, na ordem de `Manifest::addons`.
    pub addon_servers: &'a [Vec<String>],
    pub manifest: &'a Manifest,
    /// O manifest como veio da Epic; fica guardado para verificar e atualizar.
    pub manifest_bytes: &'a [u8],
}

pub struct Options {
    /// Downloads simultâneos.
    pub jobs: usize,
    /// Espera antes da segunda tentativa; dobra a cada falha.
    pub retry_delay: Duration,
    /// Arquivos instalados que precisam ser refeitos.
    pub damaged: HashSet<PathBuf>,
    /// Etiquetas das partes a instalar, além do que é obrigatório. `None` é tudo.
    pub tags: Option<BTreeSet<String>>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            jobs: 12,
            retry_delay: Duration::from_millis(500),
            damaged: HashSet::new(),
            tags: None,
        }
    }
}

/// Em bytes de download.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub done: u64,
    pub total: u64,
}

/// Deixa `dir` com a versão do manifest: instala, atualiza, repara ou continua o
/// que foi interrompido.
pub async fn install(
    source: Source<'_>,
    place: impl Into<Place>,
    options: &Options,
    on_progress: &(dyn Fn(Progress) + Sync),
) -> Result<()> {
    let chosen = options.tags.as_ref().map(|tags| {
        let mut manifest = source.manifest.clone();
        manifest.keep(tags);
        manifest
    });
    let manifest = chosen.as_ref().unwrap_or(source.manifest);
    let place = place.into();
    let mut target = tokio::task::block_in_place(|| {
        Target::open(&place, manifest, source.manifest_bytes, options)
    })?;
    let local = Arc::new(LocalChunks::new(&place, target.old.as_ref(), manifest)?);
    let chunks: HashMap<Guid, &Chunk> = manifest.chunks.iter().map(|c| (c.guid, c)).collect();
    let used: HashSet<Guid> = (0..manifest.files.len())
        .filter(|file| !target.kept.contains(file))
        .flat_map(|file| manifest.files[file].parts.iter().map(|part| part.guid))
        .collect();
    let total: u64 = used.iter().map(|guid| chunks[guid].file_size).sum();

    for round in 0..ROUNDS {
        let mut plan = target.plan()?;
        if round == 0 {
            target.check_space()?;
        }
        let missing: u64 = plan.order.iter().map(|guid| chunks[guid].file_size).sum();
        let mut progress = Progress {
            done: total - missing,
            total,
        };
        on_progress(progress);

        for file in std::mem::take(&mut plan.ready) {
            tokio::task::block_in_place(|| target.finish(file))?;
        }

        let mut jobs = Vec::with_capacity(plan.order.len());
        for guid in &plan.order {
            jobs.push((
                match manifest.store {
                    Store::Epic => chunk::path(manifest.version, chunks[guid])?,
                    Store::Gog => chunk::gog_path(chunks[guid]),
                    // Estes saem todos de `LocalChunks`.
                    Store::Package => String::new(),
                },
                chunks[guid].clone(),
            ));
        }
        // Tarefas próprias: continuam recebendo enquanto o disco está ocupado.
        // Há um único gravador, porque gravações simultâneas travam um HD.
        let mut downloads = stream::iter(jobs)
            .map(|(path, chunk)| {
                let http = source.http.clone();
                let store = manifest.store;
                let addon = match store {
                    Store::Gog => usize::from(chunk.group).checked_sub(1),
                    _ => None,
                };
                let servers = addon
                    .and_then(|index| source.addon_servers.get(index))
                    .map_or_else(|| source.servers.to_vec(), Clone::clone);
                let delay = options.retry_delay;
                let local = Arc::clone(&local);
                AbortOnDrop(tokio::spawn(async move {
                    let data = match LocalChunks::read(local, &chunk).await {
                        Some(data) => data,
                        None => chunk::fetch(&http, store, &servers, &path, &chunk, delay).await?,
                    };
                    anyhow::Ok((chunk, data))
                }))
            })
            .buffer_unordered(options.jobs.max(1));
        while let Some(result) = downloads.next().await {
            let (chunk, data) = result??;
            tokio::task::block_in_place(|| target.write(&mut plan, chunk.guid, &data))?;
            progress.done += chunk.file_size;
            on_progress(progress);
        }

        if target.finished.len() == manifest.files.len() {
            return tokio::task::block_in_place(|| target.complete());
        }
        warn!("alguns arquivos não passaram na conferência; baixando de novo");
    }
    bail!(tr!(
        "há arquivos que continuam corrompidos depois de {ROUNDS} tentativas; confira o disco"
    ))
}

/// Desiste do que estava sendo baixado para `dir`. Um jogo que já estava lá
/// continua como era. Devolve se ainda há um jogo instalado na pasta.
pub fn discard(place: impl Into<Place>) -> Result<bool> {
    let place = place.into();
    let Place { dir, control, .. } = &place;
    if !control.is_dir() {
        return Ok(false);
    }
    let lock = lock(control)?;
    ensure!(
        !is_mixed(&place),
        tr!("os arquivos já estão sendo trocados; deixe terminar, falta pouco")
    );
    remove_if_exists(fs::remove_file(control.join("novo")))?;
    remove_if_exists(fs::remove_file(control.join(NEW_PARTS)))?;
    remove_if_exists(fs::remove_file(control.join("diario")))?;
    remove_if_exists(fs::remove_dir_all(control.join("parcial")))?;
    itch::package::clear(control)?;
    if control.join("manifest").exists() {
        return Ok(true);
    }
    remove_control(control, lock)?;
    if place.addon {
        return Ok(false);
    }
    // Só sai se estiver vazia; o que não é nosso fica.
    let _ = fs::remove_dir(dir);
    Ok(false)
}

/// Apaga o jogo, com os complementos e o que foi alterado nele, ou só um
/// complemento. Devolve quantos bytes sobraram na pasta de um jogo: mods, capturas
/// e outros arquivos que não vieram da Epic.
pub fn uninstall(place: impl Into<Place>) -> Result<u64> {
    let place = place.into();
    let Place {
        dir,
        control,
        addon,
    } = &place;
    if *addon && !control.is_dir() {
        return Ok(0);
    }
    if !control.is_dir() {
        ensure!(
            is_empty_or_missing(dir)?,
            tr!(
                "{} não é cuidada pelo epic-rs; não vou mexer nela",
                dir.display()
            )
        );
        let _ = fs::remove_dir(dir);
        return Ok(0);
    }
    let lock = lock(control)?;
    let shared = if *addon {
        place.shared()?
    } else {
        for addon in place.neighbors()? {
            uninstall(&addon)?;
        }
        HashSet::new()
    };
    let mut folders = HashSet::new();
    // Com uma troca pela metade há arquivos das duas versões.
    for (name, parts) in [("manifest", PARTS), ("novo", NEW_PARTS)] {
        let Some(manifest) = place.read(name, parts)? else {
            continue;
        };
        for path in place.paths(&manifest)? {
            if shared.contains(&lower(&path)) {
                continue;
            }
            let real = dir.join(&path);
            remove_if_exists(fs::remove_file(&real))
                .with_context(|| tr!("não consegui apagar {}", real.display()))?;
            folders.extend(path.ancestors().skip(1).map(Path::to_owned));
        }
    }
    // Por último, para que repetir termine uma desinstalação que parou no meio.
    if !addon {
        remove_if_exists(fs::remove_dir_all(dir.join(".egstore")))?;
    }
    remove_control(control, lock)?;
    // As mais fundas primeiro; `remove_dir` só apaga pastas vazias.
    let mut folders: Vec<PathBuf> = folders.into_iter().collect();
    folders.sort_by_key(|folder| std::cmp::Reverse(folder.components().count()));
    for folder in folders {
        let _ = fs::remove_dir(dir.join(folder));
    }
    if *addon {
        return Ok(0);
    }
    let _ = fs::remove_dir(dir);
    Ok(folder_size(dir))
}

fn folder_size(dir: &Path) -> u64 {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    entries
        .map(|entry| match entry.metadata() {
            Ok(data) if data.is_dir() => folder_size(&entry.path()),
            Ok(data) => data.len(),
            Err(_) => 0,
        })
        .sum()
}

fn lock(control: &Path) -> Result<File> {
    let lock = File::create(control.join("trava"))?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(TryLockError::WouldBlock) => {
            bail!(tr!("este jogo já está sendo instalado ou atualizado"))
        }
        Err(TryLockError::Error(error)) => Err(error.into()),
    }
}

/// Apaga a pasta de controle, e a trava por último.
fn remove_control(control: &Path, lock: File) -> Result<()> {
    if cfg!(windows) {
        // Lá um arquivo aberto impede de apagar a pasta dele.
        drop(lock);
        return Ok(fs::remove_dir_all(control)?);
    }
    fs::remove_dir_all(control)?;
    drop(lock);
    Ok(())
}

/// Sem isto, um erro deixaria os outros downloads rodando à toa.
struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

impl<T> Future for AbortOnDrop<T> {
    type Output = Result<T, tokio::task::JoinError>;

    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        context: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        std::pin::Pin::new(&mut self.0).poll(context)
    }
}

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Chunks que já existem inteiros nos arquivos da versão instalada.
struct LocalChunks {
    places: HashMap<Guid, (PathBuf, u64)>,
    /// Uma leitura por vez, para não travar um HD.
    turn: Mutex<()>,
}

impl LocalChunks {
    fn new(place: &Place, old: Option<&Manifest>, new: &Manifest) -> Result<Self> {
        let mut places = HashMap::new();
        if let Some(old) = old {
            let paths = place.paths(old)?;
            for (guid, file, offset) in whole_chunks(old) {
                places.insert(guid, (place.dir.join(&paths[file]), offset));
            }
        }
        if new.store == Store::Package {
            let staged = place.control.join(STAGED);
            for (guid, file, offset) in whole_chunks(new) {
                places.insert(guid, (staged.join(&new.files[file].path), offset));
            }
        }
        Ok(Self {
            places,
            turn: Mutex::new(()),
        })
    }

    /// `None` se não houver uma cópia boa; aí o chunk é baixado.
    async fn read(self: Arc<Self>, chunk: &Chunk) -> Option<Vec<u8>> {
        // Sem o código não há como saber se a cópia está boa.
        let expected = chunk.hash?;
        let (path, offset) = self.places.get(&chunk.guid)?.clone();
        let size = chunk.window_size as usize;
        tokio::task::spawn_blocking(move || {
            let mut data = vec![0; size];
            {
                let _turn = self.turn.lock().ok()?;
                sys::read_exact_at(&File::open(path).ok()?, &mut data, offset).ok()?;
            }
            expected.matches(&data).then_some(data)
        })
        .await
        .ok()?
    }
}

/// Chunks guardados por inteiro num só arquivo: (GUID, arquivo, posição).
fn whole_chunks(manifest: &Manifest) -> Vec<(Guid, usize, u64)> {
    let windows: HashMap<Guid, u32> = manifest
        .chunks
        .iter()
        .map(|chunk| (chunk.guid, chunk.window_size))
        .collect();
    let mut found = Vec::new();
    for (index, file) in manifest.files.iter().enumerate() {
        let mut offset = 0;
        for part in &file.parts {
            if part.offset == 0 && windows.get(&part.guid) == Some(&part.size) {
                found.push((part.guid, index, offset));
            }
            offset += u64::from(part.size);
        }
    }
    found
}

/// Estimativa do que uma atualização precisa baixar, sem o que já está no disco.
pub fn update_size(old: &Manifest, new: &Manifest) -> u64 {
    let kept: HashSet<(&str, FileHash)> = old
        .files
        .iter()
        .map(|file| (file.path.as_str(), file.hash))
        .collect();
    let local: HashSet<Guid> = whole_chunks(old)
        .into_iter()
        .map(|(guid, ..)| guid)
        .collect();
    let needed: HashSet<Guid> = new
        .files
        .iter()
        .filter(|file| !kept.contains(&(file.path.as_str(), file.hash)))
        .flat_map(|file| file.parts.iter().map(|part| part.guid))
        .collect();
    new.chunks
        .iter()
        .filter(|chunk| needed.contains(&chunk.guid))
        .filter(|chunk| chunk.hash.is_none() || !local.contains(&chunk.guid))
        .map(|chunk| chunk.file_size)
        .sum()
}

/// Versão instalada. `None` se a instalação nunca terminou.
pub fn installed_manifest(place: impl Into<Place>) -> Result<Option<Vec<u8>>> {
    read_if_exists(&place.into().control.join("manifest"))
}

/// Partes escolhidas na versão instalada, ou na que está sendo baixada se o jogo
/// ainda não terminou de instalar. `None` é o jogo inteiro.
pub fn chosen_tags(place: impl Into<Place>) -> Result<Option<BTreeSet<String>>> {
    let control = place.into().control;
    let parts = match control.join("manifest").exists() {
        true => PARTS,
        false => NEW_PARTS,
    };
    read_tags(&control.join(parts))
}

fn read_tags(path: &Path) -> Result<Option<BTreeSet<String>>> {
    read_if_exists(path)?
        .map(|bytes| {
            serde_json::from_slice(&bytes)
                .with_context(|| tr!("{} está corrompido", path.display()))
        })
        .transpose()
}

/// Registra qual versão está em `dir`, para um jogo instalado por outro programa.
pub fn save_manifest(dir: &Path, bytes: &[u8]) -> Result<()> {
    let control = dir.join(CONTROL_DIR);
    fs::create_dir_all(&control)?;
    let temporary = control.join("adotando");
    fs::write(&temporary, bytes)?;
    OpenOptions::new()
        .write(true)
        .open(&temporary)?
        .sync_all()?;
    Ok(storage::rename(&temporary, &control.join("manifest"))?)
}

/// A troca de arquivos parou no meio: o jogo mistura duas versões.
pub fn is_mixed(place: impl Into<Place>) -> bool {
    place.into().control.join("trocando").exists()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    Missing(PathBuf),
    Changed(PathBuf),
}

impl Problem {
    pub fn path(&self) -> &Path {
        match self {
            Self::Missing(path) | Self::Changed(path) => path,
        }
    }
}

/// Compara os arquivos instalados com o manifest. Não altera nada.
pub fn verify(
    place: impl Into<Place>,
    manifest: &Manifest,
    on_progress: &dyn Fn(Progress),
) -> Result<Vec<Problem>> {
    let place = place.into();
    // O que um complemento trocou no jogo é conferido com o complemento.
    let replaced = if place.addon {
        HashSet::new()
    } else {
        place.shared()?
    };
    let mut progress = Progress {
        done: 0,
        total: manifest.install_size(),
    };
    let mut problems = Vec::new();
    for (entry, path) in manifest.files.iter().zip(place.paths(manifest)?) {
        let real = place.dir.join(&path);
        on_progress(progress);
        if replaced.contains(&lower(&path)) {
            progress.done += entry.size();
            continue;
        }
        match fs::symlink_metadata(&real) {
            Err(error) if error.kind() == ErrorKind::NotFound => {
                problems.push(Problem::Missing(path));
            }
            Err(error) => {
                return Err(error).with_context(|| tr!("não consegui ler {}", real.display()));
            }
            Ok(_) if !has_size(&real, entry.size()) => problems.push(Problem::Changed(path)),
            Ok(_) => {
                // Um setor ruim do disco também é motivo para refazer o arquivo.
                let good = is_intact(&real, entry.hash, |bytes| {
                    progress.done += bytes;
                    on_progress(progress);
                })
                .unwrap_or(false);
                if !good {
                    problems.push(Problem::Changed(path));
                }
                continue;
            }
        }
        progress.done += entry.size();
    }
    on_progress(progress);
    Ok(problems)
}

/// O que falta baixar nesta rodada.
struct Plan {
    /// Na ordem dos arquivos, para o disco gravar em sequência.
    order: Vec<Guid>,
    /// Arquivos com tudo baixado, só faltando conferir.
    ready: Vec<usize>,
    /// Quantos chunks faltam para cada arquivo.
    remaining: HashMap<usize, usize>,
    /// Onde cada chunk entra.
    uses: HashMap<Guid, Vec<Use>>,
}

struct Use {
    file: usize,
    file_offset: u64,
    chunk_offset: usize,
    size: usize,
}

/// A pasta do jogo durante a instalação.
struct Target<'a> {
    manifest: &'a Manifest,
    /// Versão instalada antes desta, se houver.
    old: Option<Manifest>,
    place: Place,
    paths: Vec<PathBuf>,
    journal: Journal,
    done: HashSet<Guid>,
    finished: HashSet<usize>,
    /// Dos prontos, os que já eram iguais na versão instalada.
    kept: HashSet<usize>,
    _lock: File,
}

impl<'a> Target<'a> {
    fn open(
        place: &Place,
        manifest: &'a Manifest,
        manifest_bytes: &[u8],
        options: &Options,
    ) -> Result<Self> {
        let paths = place.paths(manifest)?;
        let Place { dir, control, .. } = place;
        place.prepare()?;
        let lock = lock(control)?;

        // Um diário de outra versão do jogo não serve.
        let new_path = control.join("novo");
        let new_parts = control.join(NEW_PARTS);
        // O diário numera os arquivos, então também depende das partes.
        let resuming = read_if_exists(&new_path)?.is_some_and(|saved| saved == manifest_bytes)
            && read_tags(&new_parts)? == options.tags;
        if !resuming {
            remove_if_exists(fs::remove_file(control.join("diario")))?;
            remove_if_exists(fs::remove_dir_all(control.join("parcial")))?;
            // Sem `novo`, parar aqui no meio não deixa uma escolha trocada.
            remove_if_exists(fs::remove_file(&new_path))?;
            match &options.tags {
                Some(tags) => fs::write(&new_parts, serde_json::to_vec(tags)?)?,
                None => remove_if_exists(fs::remove_file(&new_parts))?,
            }
            fs::write(&new_path, manifest_bytes)?;
        }
        let old = place.installed()?;
        let (journal, done, recorded) = Journal::open(&control.join("diario"))?;
        let mut target = Self {
            manifest,
            old,
            place: place.clone(),
            paths,
            journal,
            done,
            finished: HashSet::new(),
            kept: HashSet::new(),
            _lock: lock,
        };
        target.kept = target.unchanged(&options.damaged, is_mixed(place) && !resuming)?;
        let mut finished = target.kept.clone();
        // Anotado como pronto: está no provisório ou já foi para o lugar.
        finished.extend(recorded.into_iter().filter(|&file| {
            manifest.files.get(file).is_some_and(|entry| {
                has_size(&target.partial(file), entry.size())
                    || has_size(&dir.join(&target.paths[file]), entry.size())
            })
        }));
        target.finished = finished;
        Ok(target)
    }

    /// Arquivos iguais nas duas versões. Os que o jogo ou o usuário alterou ficam
    /// como estão; só o reparo os refaz.
    fn unchanged(&self, damaged: &HashSet<PathBuf>, mixed: bool) -> Result<HashSet<usize>> {
        let files = self.paths.iter().zip(&self.manifest.files).enumerate();
        if mixed {
            // Uma troca parou no meio e agora há outra versão: só o conteúdo diz
            // o que cada arquivo é.
            return Ok(files
                .filter(|(_, (path, entry))| {
                    let path = self.place.dir.join(path);
                    has_size(&path, entry.size())
                        && is_intact(&path, entry.hash, |_| {}).unwrap_or(false)
                })
                .map(|(index, _)| index)
                .collect());
        }
        let Some(old) = &self.old else {
            return Ok(HashSet::new());
        };
        let before: HashMap<PathBuf, FileHash> = self
            .place
            .paths(old)?
            .into_iter()
            .zip(old.files.iter().map(|file| file.hash))
            .collect();
        Ok(files
            .filter(|(_, (path, entry))| {
                before.get(*path) == Some(&entry.hash)
                    && !damaged.contains(*path)
                    && self.place.dir.join(path).is_file()
            })
            .map(|(index, _)| index)
            .collect())
    }

    fn pending(&self) -> impl Iterator<Item = usize> {
        (0..self.manifest.files.len()).filter(|file| !self.finished.contains(file))
    }

    fn partial(&self, file: usize) -> PathBuf {
        self.place.control.join("parcial").join(&self.paths[file])
    }

    /// Decide o que baixar e prepara os arquivos provisórios.
    fn plan(&self) -> Result<Plan> {
        let mut plan = Plan {
            order: Vec::new(),
            ready: Vec::new(),
            remaining: HashMap::new(),
            uses: HashMap::new(),
        };
        let mut needed = HashSet::new();
        let pending: Vec<usize> = self.pending().collect();
        for &file in &pending {
            let entry = &self.manifest.files[file];
            let fresh = !has_size(&self.partial(file), entry.size());
            let mut file_offset = 0;
            for part in &entry.parts {
                if (fresh || !self.done.contains(&part.guid)) && needed.insert(part.guid) {
                    plan.order.push(part.guid);
                }
                plan.uses.entry(part.guid).or_default().push(Use {
                    file,
                    file_offset,
                    chunk_offset: part.offset as usize,
                    size: part.size as usize,
                });
                file_offset += u64::from(part.size);
            }
        }
        for &file in &pending {
            let missing: HashSet<Guid> = self.manifest.files[file]
                .parts
                .iter()
                .map(|part| part.guid)
                .filter(|guid| needed.contains(guid))
                .collect();
            if missing.is_empty() {
                plan.ready.push(file);
            } else {
                plan.remaining.insert(file, missing.len());
            }
        }
        Ok(plan)
    }

    fn check_space(&self) -> Result<()> {
        let needed: u64 = self
            .pending()
            .map(|file| {
                let used = fs::metadata(self.partial(file)).map_or(0, |data| sys::allocated(&data));
                self.manifest.files[file].size().saturating_sub(used)
            })
            .sum();
        check_free(&self.place.dir, needed)
    }

    /// Grava o chunk em todos os arquivos que o usam.
    fn write(&mut self, plan: &mut Plan, guid: Guid, data: &[u8]) -> Result<()> {
        let uses = plan.uses.remove(&guid).unwrap_or_default();
        let mut touched = HashSet::new();
        let mut open: Option<(usize, File)> = None;
        for part in &uses {
            let content = data
                .get(part.chunk_offset..part.chunk_offset + part.size)
                .with_context(|| tr!("o chunk {guid} é menor que o esperado"))?;
            if open.as_ref().is_none_or(|(file, _)| *file != part.file) {
                open = Some((part.file, self.create_partial(part.file)?));
            }
            if let Some((_, file)) = &open {
                sys::write_all_at(file, content, part.file_offset)
                    .with_context(|| tr!("não consegui gravar {:?}", self.paths[part.file]))?;
            }
            touched.insert(part.file);
        }
        drop(open);
        self.journal.chunk(guid)?;
        self.done.insert(guid);
        for file in touched {
            if let Some(count) = plan.remaining.get_mut(&file) {
                *count -= 1;
                if *count == 0 {
                    plan.remaining.remove(&file);
                    self.finish(file)?;
                }
            }
        }
        Ok(())
    }

    fn create_partial(&self, file: usize) -> Result<File> {
        let path = self.partial(file);
        let open = || {
            OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(&path)
        };
        let handle = match open() {
            Err(error) if error.kind() == ErrorKind::NotFound => {
                fs::create_dir_all(path.parent().context(tr!("caminho sem pasta"))?)?;
                open()
            }
            other => other,
        }
        .with_context(|| tr!("não consegui criar {}", path.display()))?;
        let size = self.manifest.files[file].size();
        if handle.metadata()?.len() != size {
            handle.set_len(size)?;
        }
        Ok(handle)
    }

    /// Confere o arquivo provisório. Se estiver danificado, apaga, e a
    /// próxima rodada baixa de novo.
    fn finish(&mut self, file: usize) -> Result<()> {
        let entry = &self.manifest.files[file];
        let partial = self.partial(file);
        if entry.size() == 0 {
            self.create_partial(file)?;
        }
        if !is_intact(&partial, entry.hash, |_| {})? {
            warn!("{:?} não passou na conferência", entry.path);
            fs::remove_file(&partial)?;
            return Ok(());
        }
        if entry.executable {
            sys::make_executable(&partial)?;
        }
        sys::flush_file(&partial)?;
        self.journal.file(file)?;
        self.finished.insert(file);
        Ok(())
    }

    /// Troca a versão antiga pela nova. Se parar no meio, repetir termina a troca.
    fn complete(self) -> Result<()> {
        let control = &self.place.control;
        sys::flush_disk(&self.place.dir)?;
        File::create(control.join("trocando"))?.sync_all()?;

        self.remove_obsolete()?;
        for (file, path) in self.paths.iter().enumerate() {
            let partial = self.partial(file);
            if !partial.exists() {
                continue;
            }
            let path = self.place.dir.join(path);
            fs::create_dir_all(path.parent().context(tr!("caminho sem pasta"))?)?;
            storage::rename(&partial, &path)
                .with_context(|| tr!("não consegui gravar {}", path.display()))?;
        }
        sys::flush_disk(&self.place.dir)?;
        // Parar entre estas trocas deixa `trocando`, e repetir confere tudo.
        match control.join(NEW_PARTS) {
            parts if parts.exists() => storage::rename(&parts, &control.join(PARTS))?,
            _ => remove_if_exists(fs::remove_file(control.join(PARTS)))?,
        }
        // Só então o jogo pode ser dado como instalado.
        storage::rename(&control.join("novo"), &control.join("manifest"))?;
        fs::remove_file(control.join("trocando"))?;
        remove_if_exists(fs::remove_dir_all(control.join("parcial")))?;
        remove_if_exists(fs::remove_file(control.join("diario")))
    }

    /// Apaga o que saiu do jogo, menos o que foi alterado depois de instalado.
    fn remove_obsolete(&self) -> Result<()> {
        let Some(old) = &self.old else {
            return Ok(());
        };
        // No Windows, mudar só as maiúsculas de um nome não cria outro arquivo.
        let key = |path: &PathBuf| match cfg!(windows) {
            true => lower(path).into(),
            false => path.clone(),
        };
        let current: HashSet<PathBuf> = self.paths.iter().map(key).collect();
        let shared = self.place.shared()?;
        for (path, entry) in self.place.paths(old)?.iter().zip(&old.files) {
            let real = self.place.dir.join(path);
            if current.contains(&key(path))
                || shared.contains(&lower(path))
                || !has_size(&real, entry.size())
                || !is_intact(&real, entry.hash, |_| {})?
            {
                continue;
            }
            fs::remove_file(&real)?;
            // `remove_dir` só apaga pastas vazias.
            for folder in path.ancestors().skip(1) {
                if folder.as_os_str().is_empty()
                    || fs::remove_dir(self.place.dir.join(folder)).is_err()
                {
                    break;
                }
            }
        }
        Ok(())
    }
}

/// Registros de 17 bytes: `c` + GUID do chunk gravado, ou `f` + número do arquivo pronto.
struct Journal(File);

const RECORD: usize = 17;

impl Journal {
    fn open(path: &Path) -> Result<(Self, HashSet<Guid>, HashSet<usize>)> {
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        let (records, _) = bytes.as_chunks::<RECORD>();
        // Uma queda pode ter deixado um registro pela metade.
        file.set_len((records.len() * RECORD) as u64)?;
        let file = OpenOptions::new().append(true).open(path)?;

        let (mut chunks, mut files) = (HashSet::new(), HashSet::new());
        for record in records {
            let number = |index: usize| {
                let start = 1 + index * 4;
                u32::from_le_bytes([0, 1, 2, 3].map(|byte| record[start + byte]))
            };
            match record[0] {
                b'c' => _ = chunks.insert(Guid([0, 1, 2, 3].map(number))),
                b'f' => _ = files.insert(number(0) as usize),
                _ => {}
            }
        }
        Ok((Self(file), chunks, files))
    }

    fn chunk(&mut self, guid: Guid) -> Result<()> {
        self.append(b'c', guid.0)
    }

    fn file(&mut self, file: usize) -> Result<()> {
        self.append(b'f', [u32::try_from(file)?, 0, 0, 0])
    }

    fn append(&mut self, kind: u8, numbers: [u32; 4]) -> Result<()> {
        let mut record = vec![kind];
        record.extend(numbers.iter().flat_map(|number| number.to_le_bytes()));
        self.0
            .write_all(&record)
            .context(tr!("não consegui gravar o diário"))
    }
}

/// Caminhos no disco. O Windows não diferencia `Data` de `data`; aqui seriam
/// duas pastas e o jogo não acharia parte dos arquivos, então vale a primeira grafia.
pub fn disk_paths(manifest: &Manifest) -> Result<Vec<PathBuf>> {
    paths_in(&mut HashMap::new(), manifest)
}

/// `folders` traz, e recebe, a grafia escolhida para cada pasta.
fn paths_in(folders: &mut HashMap<String, String>, manifest: &Manifest) -> Result<Vec<PathBuf>> {
    let mut seen = HashSet::new();
    let mut paths = Vec::with_capacity(manifest.files.len());
    for file in &manifest.files {
        ensure!(
            file.symlink_target.is_empty(),
            tr!("{:?} é um atalho, o que ainda não é suportado", file.path)
        );
        let (folder, name) = file.path.rsplit_once('/').unwrap_or(("", &file.path));
        let mut real = String::new();
        for part in folder.split('/').filter(|part| !part.is_empty()) {
            let wanted = format!("{real}{part}/");
            real = folders
                .entry(wanted.to_lowercase())
                .or_insert(wanted)
                .clone();
        }
        let path = format!("{real}{name}");
        ensure!(
            !path.to_lowercase().starts_with(CONTROL_DIR),
            tr!("o jogo usa um nome reservado: {path:?}")
        );
        ensure!(
            seen.insert(path.to_lowercase()),
            tr!("dois arquivos só diferem em maiúsculas: {path:?}")
        );
        paths.push(path.into());
    }
    Ok(paths)
}

/// Nome de pasta a partir do título do jogo.
pub fn folder_name(title: &str, app_name: &str) -> String {
    let clean: String = title
        .chars()
        .filter(|c| !c.is_control() && !r#"/\:*?"<>|™®©"#.contains(*c))
        .collect();
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    let clean = clean.trim_matches(['.', ' ']);
    if clean.is_empty() || (cfg!(windows) && !sys::is_windows_name(clean)) {
        app_name.replace(['/', '.'], "_")
    } else {
        clean.to_owned()
    }
}

/// Falha se o disco de `dir` não tiver `needed` bytes livres e uma folga.
pub fn check_free(dir: &Path, needed: u64) -> Result<()> {
    let needed = needed.saturating_add(SPARE_SPACE);
    let free = sys::free_space(dir)?;
    ensure!(
        free >= needed,
        tr!(
            "falta espaço em {}: precisa de {:.1} GB e há {:.1} GB livres",
            dir.display(),
            needed as f64 / 1e9,
            free as f64 / 1e9
        )
    );
    Ok(())
}

/// O arquivo tem o conteúdo esperado?
fn is_intact(path: &Path, expected: FileHash, mut on_read: impl FnMut(u64)) -> Result<bool> {
    let mut file = File::open(path)?;
    let mut checker = expected.checker();
    let mut buffer = vec![0; 1 << 20];
    loop {
        match file.read(&mut buffer)? {
            0 => return Ok(checker.finish() == expected),
            count => {
                checker.update(&buffer[..count]);
                on_read(count as u64);
            }
        }
    }
}

fn read_if_exists(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| tr!("não consegui ler {}", path.display())),
    }
}

fn has_size(path: &Path, size: u64) -> bool {
    fs::symlink_metadata(path).is_ok_and(|data| data.is_file() && data.len() == size)
}

fn is_empty_or_missing(dir: &Path) -> Result<bool> {
    match fs::read_dir(dir) {
        Ok(mut entries) => Ok(entries.next().is_none()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(true),
        Err(error) => Err(error).with_context(|| tr!("não consegui ler {}", dir.display())),
    }
}

fn remove_if_exists(result: std::io::Result<()>) -> Result<()> {
    match result {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}
