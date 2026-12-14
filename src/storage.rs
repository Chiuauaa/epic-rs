//! Arquivos privados, gravados de forma atômica, e travas entre processos.

use std::{
    fs::{self, File},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result};
use serde::Serialize;
use tempfile::NamedTempFile;

use crate::i18n::tr;
use crate::sys;

pub fn create_private_dir(dir: &Path) -> Result<()> {
    sys::private_dir(dir).with_context(|| tr!("não consegui preparar {}", dir.display()))
}

/// Grava num temporário e troca pelo definitivo, para uma queda no meio da
/// gravação não destruir a versão anterior.
pub fn write_private(path: &Path, value: &impl Serialize) -> Result<()> {
    write(path, || Ok(serde_json::to_vec_pretty(value)?))
}

/// Como `write_private`, para segredos: onde dá, cifrado para este usuário.
pub fn write_secret(path: &Path, value: &impl Serialize) -> Result<()> {
    write(path, || Ok(sys::seal(serde_json::to_vec_pretty(value)?)?))
}

fn write(path: &Path, content: impl FnOnce() -> Result<Vec<u8>>) -> Result<()> {
    let dir = path.parent().context(tr!("caminho sem pasta"))?;
    create_private_dir(dir)?;
    let write = || -> Result<()> {
        // `tempfile` já cria o arquivo só para o usuário.
        let mut file = NamedTempFile::new_in(dir)?;
        file.write_all(&content()?)?;
        file.as_file().sync_all()?;
        persist(file, path)
    };
    write().with_context(|| tr!("não consegui gravar {}", path.display()))
}

/// Põe o temporário no lugar definitivo, trocando o que houver lá.
pub fn persist(file: NamedTempFile, path: &Path) -> Result<()> {
    // Fecha antes: o Windows pode recusar renomear um arquivo ainda aberto.
    let (_, temporary) = file.keep()?;
    let result = rename(&temporary, path);
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    Ok(result?)
}

/// No Windows, um antivírus pode segurar por um instante um arquivo recém-criado.
pub fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut tries = if cfg!(windows) { 20 } else { 0 };
    loop {
        match fs::rename(from, to) {
            Err(error) if tries > 0 && error.kind() == ErrorKind::PermissionDenied => {
                tries -= 1;
                std::thread::sleep(Duration::from_millis(50));
            }
            result => return result,
        }
    }
}

/// Como `rename`, mas também entre discos, sem nunca deixar `to` pela metade.
pub fn relocate(from: &Path, to: &Path) -> Result<()> {
    match rename(from, to) {
        Err(error) if error.kind() == ErrorKind::CrossesDevices => {
            let modified = fs::metadata(from)?.modified()?;
            let folder = to.parent().context(tr!("caminho sem pasta"))?;
            let mut file = NamedTempFile::new_in(folder)?;
            std::io::copy(&mut File::open(from)?, &mut file)?;
            file.as_file().set_modified(modified)?;
            file.as_file().sync_all()?;
            persist(file, to)?;
            Ok(fs::remove_file(from)?)
        }
        result => Ok(result?),
    }
}

/// Lê um arquivo privado e corrige a permissão dele. `None` se não existe.
pub fn read_private(path: &Path) -> Result<Option<Vec<u8>>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(error).with_context(|| tr!("não consegui ler {}", path.display()));
        }
    };
    sys::private_file(path).with_context(|| tr!("não consegui proteger {}", path.display()))?;
    Ok(Some(bytes))
}

/// O que `write_secret` gravou.
pub fn read_secret(path: &Path) -> Result<Option<Vec<u8>>> {
    let sealed = read_private(path)?;
    sealed
        .map(sys::unseal)
        .transpose()
        .with_context(|| tr!("{} não é deste usuário ou está estragado", path.display()))
}

/// Espera a vez e trava; a trava é solta quando o `File` é descartado.
pub async fn lock(path: PathBuf) -> Result<File> {
    create_private_dir(path.parent().context(tr!("caminho sem pasta"))?)?;
    tokio::task::spawn_blocking(move || {
        let file = sys::private_options()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&path)
            .with_context(|| tr!("não consegui abrir {}", path.display()))?;
        file.lock()
            .with_context(|| tr!("não consegui travar {}", path.display()))?;
        Ok(file)
    })
    .await?
}
