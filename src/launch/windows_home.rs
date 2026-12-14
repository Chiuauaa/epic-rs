//! No Windows o jogo abre direto. Aqui ficam só as anotações do epic-rs sobre ele;
//! os saves ficam nas pastas do usuário, e `saves` separa os de cada conta.

use std::{
    ffi::OsString,
    fs,
    io::{ErrorKind, Write},
    os::windows::io::BorrowedHandle,
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use tokio::process::Command;
use tracing::debug;

use super::{GameLock, check_ids, proton::Proton};
use crate::i18n::tr;
use crate::{config, installed::Installed, sys};

/// Este jogo só abre com permissão de administrador.
const ELEVATION_REQUIRED: i32 = 740;

/// Longe do jogo, que pode estar numa pasta em que o usuário não grava.
pub(super) fn prefix_root(_game: &Installed, app_name: &str) -> Result<PathBuf> {
    Ok(config::state_dir()?.join("jogos").join(app_name))
}

/// Apaga o que o epic-rs guarda deste jogo: saves à parte, cópias e anotações. Os
/// que estão na pasta do próprio jogo ficam.
pub fn remove_homes(game: &Installed, app_name: &str) -> Result<()> {
    check_ids(app_name, "conta")?;
    let root = prefix_root(game, app_name)?;
    let entries = match fs::read_dir(&root) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        entries => entries?,
    };
    for entry in entries {
        let entry = entry?;
        // A trava está em uso agora mesmo.
        if entry.file_name() == "aberto" {
            continue;
        }
        let path = entry.path();
        let removed = if entry.file_type()?.is_dir() {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
        removed.with_context(|| tr!("não consegui apagar {}", path.display()))?;
    }
    Ok(())
}

/// As anotações do epic-rs sobre um jogo numa conta.
#[derive(Debug)]
pub struct Home {
    dir: PathBuf,
}

impl Home {
    pub fn find(game: &Installed, app_name: &str, account: &str, _: &Path) -> Result<Self> {
        Self::own(game, app_name, account)
    }

    pub fn own(game: &Installed, app_name: &str, account: &str) -> Result<Self> {
        check_ids(app_name, account)?;
        Ok(Self {
            dir: prefix_root(game, app_name)?.join(account),
        })
    }

    pub fn is_official(&self) -> bool {
        false
    }

    pub fn path(&self) -> PathBuf {
        self.dir.clone()
    }

    /// Não há ambiente para preparar; basta a pasta.
    pub fn is_ready(&self) -> bool {
        fs::create_dir_all(&self.dir).is_ok()
    }

    pub fn proton(&self) -> Option<Proton> {
        None
    }
}

/// Um jogo reservado para ser aberto.
pub struct Prefix {
    home: Home,
    /// Pasta do epic-rs para este jogo.
    own: PathBuf,
    _lock: GameLock,
}

impl Prefix {
    /// Reserva o jogo. Falha se ele já estiver aberto, com qualquer conta.
    pub fn open(game: &Installed, app_name: &str, player: &str, home: Home) -> Result<Self> {
        let lock = GameLock::acquire(game, app_name, &tr!("aberto com a conta {player}"))?;
        fs::create_dir_all(&home.dir)
            .with_context(|| tr!("não consegui criar {}", home.dir.display()))?;
        Ok(Self {
            home,
            own: prefix_root(game, app_name)?,
            _lock: lock,
        })
    }

    pub fn path(&self) -> PathBuf {
        self.home.path()
    }

    pub fn is_ready(&self) -> bool {
        self.home.is_ready()
    }

    /// Guarda o comprovante de posse, na pasta do usuário.
    pub fn save_ownership_token(&self, token: &[u8]) -> Result<PathBuf> {
        let path = self.own.join("posse.ovt");
        sys::private_options()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&path)?
            .write_all(token)?;
        Ok(path)
    }

    pub async fn prepare(&self, _: &Path, _: &Path) -> Result<()> {
        Ok(())
    }

    /// Abre o jogo e espera ele fechar, com tudo o que ele tiver aberto.
    pub async fn run(
        &self,
        _: Option<&Path>,
        log: &Path,
        exe: &Path,
        args: &[OsString],
        folder: Option<&Path>,
    ) -> Result<ExitStatus> {
        let folder = folder
            .or(exe.parent())
            .context(tr!("executável sem pasta"))?;
        let output = sys::private_options()
            .create(true)
            .append(true)
            .open(log)
            .with_context(|| tr!("não consegui criar {}", log.display()))?;
        let spawned = Command::new(exe)
            .args(args)
            .current_dir(folder)
            .stdin(Stdio::null())
            .stdout(output.try_clone()?)
            .stderr(output)
            .spawn();
        let mut child = match spawned {
            Err(error) if error.raw_os_error() == Some(ELEVATION_REQUIRED) => bail!(tr!(
                "este jogo pede permissão de administrador; abra o epic-rs como administrador"
            )),
            child => child.with_context(|| tr!("não consegui abrir {}", exe.display()))?,
        };
        // Alguns jogos abrem outro programa e saem.
        let family = child.raw_handle().map(|handle| {
            // SAFETY: `child` continua dono do processo durante a chamada.
            sys::Family::of(unsafe { BorrowedHandle::borrow_raw(handle) })
        });
        let status = child.wait().await?;
        match family {
            Some(Ok(family)) => {
                while family.is_open() {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
            Some(Err(error)) => debug!("não vou esperar os outros programas do jogo: {error}"),
            None => {}
        }
        Ok(status)
    }
}
