//! No Linux, cada conta joga num ambiente do Proton só dela.

use std::{
    ffi::{OsStr, OsString},
    fs,
    io::Write,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
};

use anyhow::{Context, Result, bail, ensure};
use tokio::process::Command;
use tracing::debug;

use super::{GameLock, check_ids, proton::Proton, umu::Identity};
use crate::i18n::tr;
use crate::{installed::Installed, sys};

pub(super) fn prefix_root(game: &Installed, app_name: &str) -> Result<PathBuf> {
    Ok(game
        .path
        .parent()
        .context(tr!("a pasta do jogo não tem uma pasta acima"))?
        .join(".epic-rs-prefixos")
        .join(app_name))
}

/// Apaga o registro do Windows e os saves deste PC, de todas as contas.
pub fn remove_homes(game: &Installed, app_name: &str) -> Result<()> {
    // Confere o código antes de formar um caminho que será apagado.
    let root = Home::own(game, app_name, "conta")?
        .dir
        .parent()
        .context(tr!("pasta inválida"))?
        .to_owned();
    match fs::remove_dir_all(&root) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => result.with_context(|| tr!("não consegui apagar {}", root.display())),
    }
}

/// Onde ficam o registro do Windows e os saves de um jogo numa conta.
#[derive(Debug)]
pub struct Home {
    /// Pasta que o Proton recebe.
    dir: PathBuf,
    official: bool,
}

impl Home {
    /// O ambiente do launcher oficial, se ele instalou o jogo, já o abriu e usa
    /// esta conta; senão, o nosso. Ele tem um só para todas as contas, então
    /// qualquer outra ganha o seu, para não misturar os saves.
    pub fn find(game: &Installed, app_name: &str, account: &str, data_dir: &Path) -> Result<Self> {
        let own = Self::own(game, app_name, account)?;
        let launcher = data_dir.join("com.epicgames.eglv2");
        let dir = launcher.join("compat/compatdata").join(app_name);
        let usable = game.official
            && launcher.join("settings/account").join(account).is_dir()
            && dir.join("pfx/system.reg").exists();
        Ok(if usable {
            Self {
                dir,
                official: true,
            }
        } else {
            own
        })
    }

    /// Fica ao lado do jogo, e não dentro, para sobreviver a uma reinstalação.
    pub fn own(game: &Installed, app_name: &str, account: &str) -> Result<Self> {
        check_ids(app_name, account)?;
        Ok(Self {
            dir: prefix_root(game, app_name)?.join(account),
            official: false,
        })
    }

    pub fn is_official(&self) -> bool {
        self.official
    }

    /// Pasta que contém o `drive_c`.
    pub fn path(&self) -> PathBuf {
        if self.official {
            self.dir.join("pfx")
        } else {
            self.dir.clone()
        }
    }

    pub fn is_ready(&self) -> bool {
        self.path().join("system.reg").exists()
    }

    /// O último Proton que rodou aqui. Um mais antigo poderia estragar o ambiente.
    pub fn proton(&self) -> Option<Proton> {
        let config = fs::read_to_string(self.dir.join("config_info")).ok()?;
        let fonts = config.lines().nth(1)?;
        let path = PathBuf::from(fonts.split("/files/").next()?);
        path.join("proton").is_file().then_some(())?;
        Some(Proton {
            name: path.file_name()?.to_str()?.to_owned(),
            path,
        })
    }

    /// Se algum programa está usando este ambiente, aberto por quem for.
    fn is_busy(&self) -> bool {
        let processes = fs::read_dir("/proc").into_iter().flatten().flatten();
        processes
            // Os de outros usuários não podem ser lidos, nem interessam.
            .filter_map(|process| fs::read(process.path().join("environ")).ok())
            .any(|environ| {
                environ.split(|byte| *byte == 0).any(|variable| {
                    let path = variable
                        .strip_prefix(b"STEAM_COMPAT_DATA_PATH=")
                        .or_else(|| variable.strip_prefix(b"WINEPREFIX="));
                    path.is_some_and(|path| {
                        let path = Path::new(OsStr::from_bytes(path));
                        path == self.dir || path == self.dir.join("pfx")
                    })
                })
            })
    }
}

/// Um jogo reservado para ser aberto.
pub struct Prefix {
    home: Home,
    /// Pasta do epic-rs para este jogo.
    own: PathBuf,
    identity: Identity,
    _lock: GameLock,
}

impl Prefix {
    /// Reserva o jogo. Falha se ele já estiver aberto, com qualquer conta.
    pub fn open(game: &Installed, app_name: &str, player: &str, home: Home) -> Result<Self> {
        let lock = GameLock::acquire(game, app_name, &tr!("aberto com a conta {player}"))?;
        ensure!(!home.is_busy(), tr!("{} já está aberto", game.title));
        fs::create_dir_all(&home.dir)
            .with_context(|| tr!("não consegui criar {}", home.dir.display()))?;
        Ok(Self {
            home,
            own: prefix_root(game, app_name)?,
            identity: Identity::default(),
            _lock: lock,
        })
    }

    /// Para o umu aplicar as correções deste jogo.
    pub fn identify(&mut self, identity: Identity) {
        self.identity = identity;
    }

    pub fn path(&self) -> PathBuf {
        self.home.path()
    }

    pub fn is_ready(&self) -> bool {
        self.home.is_ready()
    }

    /// Guarda o comprovante de posse, legível só pelo usuário.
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

    /// Cria o ambiente. Demora na primeira vez, por isso acontece antes de pedir
    /// o código de login, que vence rápido.
    pub async fn prepare(&self, proton: &Path, log: &Path) -> Result<()> {
        let status = self
            .command(proton, log)?
            .args(["wineboot", "-u"])
            .status()
            .await
            .context(tr!("não consegui rodar umu-run; instale o umu-launcher"))?;
        if !status.success() || !self.is_ready() {
            bail!(tr!(
                "o Proton não conseguiu preparar o jogo; veja {}",
                log.display()
            ));
        }
        Ok(())
    }

    /// Abre o jogo e espera ele fechar. Sem `proton`, é um programa de Linux.
    pub async fn run(
        &self,
        proton: Option<&Path>,
        log: &Path,
        exe: &Path,
        args: &[OsString],
        folder: Option<&Path>,
    ) -> Result<ExitStatus> {
        let folder = folder
            .or(exe.parent())
            .context(tr!("executável sem pasta"))?;
        let Some(proton) = proton else {
            return logged(&mut Command::new(exe), log)?
                .args(args)
                .current_dir(folder)
                .status()
                .await
                .with_context(|| tr!("não consegui abrir {}", exe.display()));
        };
        let mut command = self.command(proton, log)?;
        command.arg(exe).args(args).current_dir(folder);
        if !self.home.official {
            return command
                .status()
                .await
                .context(tr!("não consegui rodar umu-run; instale o umu-launcher"));
        }
        let status = command
            .env("STEAM_COMPAT_INSTALL_PATH", folder)
            .status()
            .await
            .with_context(|| tr!("não consegui rodar {}", proton.display()))?;
        // Alguns jogos abrem outro programa e saem; o umu espera por ele, e aqui
        // quem sabe quando tudo fechou é o servidor do Wine.
        let wait = Command::new(proton.join("files/bin/wineserver"))
            .arg("-w")
            .env("WINEPREFIX", self.home.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
        if let Err(error) = wait {
            debug!("não esperei os outros programas do jogo: {error}");
        }
        Ok(status)
    }

    fn command(&self, proton: &Path, log: &Path) -> Result<Command> {
        let mut command = if self.home.official {
            // Do jeito que o launcher oficial abre, para o ambiente continuar
            // servindo aos dois.
            let mut command = Command::new(proton.join("proton"));
            command
                .arg("waitforexitandrun")
                .env("STEAM_COMPAT_DATA_PATH", &self.home.dir)
                .env("STEAM_COMPAT_CLIENT_INSTALL_PATH", proton);
            command
        } else {
            let mut command = Command::new("umu-run");
            command
                .env("WINEPREFIX", &self.home.dir)
                .env("PROTONPATH", proton)
                .env("GAMEID", &self.identity.game)
                .env("STORE", self.identity.store);
            command
        };
        // No modo de depuração o umu escreveria os argumentos, com o código, no log.
        command.env_remove("UMU_LOG").env_remove("PROTON_LOG");
        logged(&mut command, log)?;
        Ok(command)
    }
}

/// Manda o que o programa escrever para `log`.
fn logged<'a>(command: &'a mut Command, log: &Path) -> Result<&'a mut Command> {
    let output = sys::private_options()
        .create(true)
        .append(true)
        .open(log)
        .with_context(|| tr!("não consegui criar {}", log.display()))?;
    Ok(command
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(output))
}
