//! Abre um jogo instalado, com a conta escolhida.
pub mod proton;
pub mod umu;

#[cfg(unix)]
#[path = "proton_home.rs"]
mod home;
#[cfg(windows)]
#[path = "windows_home.rs"]
mod home;

use crate::i18n::tr;

pub use home::{Home, Prefix, remove_homes};

use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions, TryLockError},
    io::Read,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};

use crate::installed::Installed;

/// Dados que o jogo recebe para entrar na conta sem pedir senha.
pub struct Session<'a> {
    pub app_name: &'a str,
    pub namespace: &'a str,
    pub account_id: &'a str,
    pub account_name: &'a str,
    /// Código de uso único, válido por poucos minutos. Nunca vai para o log.
    pub exchange_code: &'a str,
    /// Comprovante de posse, para os jogos que o exigem.
    pub ownership_token: Option<&'a Path>,
}

/// Argumentos que o launcher oficial passa aos jogos.
pub fn arguments(
    game: &Installed,
    extra: Option<&str>,
    session: &Session<'_>,
) -> Result<Vec<OsString>> {
    let mut args: Vec<OsString> = split_command(&game.launch_command)?
        .into_iter()
        .chain(split_command(extra.unwrap_or_default())?)
        .chain([
            "-AUTH_LOGIN=unused".to_owned(),
            format!("-AUTH_PASSWORD={}", session.exchange_code),
            "-AUTH_TYPE=exchangecode".to_owned(),
            format!("-epicapp={}", session.app_name),
            "-epicenv=Prod".to_owned(),
            "-EpicPortal".to_owned(),
            format!("-epicusername={}", session.account_name),
            format!("-epicuserid={}", session.account_id),
            format!("-epiclocale={}", crate::i18n::current().epic()),
            format!("-epicsandboxid={}", session.namespace),
        ])
        .map(OsString::from)
        .collect();
    if let Some(id) = &game.deployment_id {
        args.push(format!("-epicdeploymentid={id}").into());
    }
    if let Some(path) = session.ownership_token {
        // Dentro do Proton, a raiz do Linux é a unidade Z:.
        let root = if cfg!(windows) { "" } else { "Z:" };
        let mut arg = OsString::from(format!("-epicovt={root}"));
        arg.push(path.as_os_str().to_string_lossy().replace('/', "\\"));
        args.push(arg);
    }
    Ok(args)
}

/// Separa por espaços, respeitando aspas duplas. A barra invertida é comum em
/// caminhos do Windows e não escapa nada.
pub fn split_command(text: &str) -> Result<Vec<String>> {
    let mut args = Vec::new();
    let mut current: Option<String> = None;
    let mut quoted = false;
    for c in text.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                current.get_or_insert_default();
            }
            c if c.is_whitespace() && !quoted => args.extend(current.take()),
            c => current.get_or_insert_default().push(c),
        }
    }
    ensure!(!quoted, tr!("aspas sem fechar nos argumentos do jogo"));
    args.extend(current);
    Ok(args)
}

/// Executável do jogo no disco, sem diferenciar maiúsculas, como no Windows.
pub fn executable(game: &Installed) -> Result<PathBuf> {
    let wanted = game.launch_exe.replace('\\', "/");
    ensure!(
        !wanted.is_empty(),
        tr!("{} não tem um executável para abrir", game.title)
    );
    inside(&game.path, &wanted)
}

/// Feito para o Windows? No próprio Windows, tudo é.
pub fn is_windows_program(exe: &Path) -> Result<bool> {
    let mut start = [0; 2];
    let read = File::open(exe).and_then(|mut file| file.read_exact(&mut start));
    read.with_context(|| tr!("não consegui ler {}", exe.display()))?;
    Ok(cfg!(windows) || start == *b"MZ")
}

/// Acha `wanted`, separado por `/`, dentro da pasta do jogo.
pub fn inside(root: &Path, wanted: &str) -> Result<PathBuf> {
    let mut path = root.to_owned();
    for part in wanted.split('/').filter(|part| !part.is_empty()) {
        ensure!(part != "..", tr!("executável fora da pasta do jogo"));
        let exact = path.join(part);
        path = if exact.exists() {
            exact
        } else {
            fs::read_dir(&path)
                .ok()
                .into_iter()
                .flatten()
                .flatten()
                .find(|entry| {
                    entry.file_name().to_string_lossy().to_lowercase() == part.to_lowercase()
                })
                .with_context(|| tr!("não achei {wanted} em {}", root.display()))?
                .path()
        };
    }
    Ok(path)
}

/// Onde fica escrito quem está com a trava. No Windows ninguém lê um arquivo
/// travado, por isso lá é outro.
const LOCK_STATE: &str = if cfg!(windows) {
    "aberto-por"
} else {
    "aberto"
};

/// Impede abrir um jogo duas vezes ou mexer nos arquivos enquanto ele roda.
pub struct GameLock {
    file: File,
}

impl Drop for GameLock {
    fn drop(&mut self) {
        // Só fechar não basta: um processo que esteja nascendo neste instante tem uma
        // cópia do arquivo aberto, e a trava duraria até ele começar.
        let _ = self.file.unlock();
    }
}

impl GameLock {
    /// `state` completa a frase "o jogo já está ..." para quem chegar depois.
    pub fn acquire(game: &Installed, app_name: &str, state: &str) -> Result<Self> {
        // Um complemento muda os arquivos do jogo dele.
        let app_name = game.addon_of.as_deref().unwrap_or(app_name);
        let root = home::prefix_root(game, app_name)?;
        fs::create_dir_all(&root).with_context(|| tr!("não consegui criar {}", root.display()))?;
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(root.join("aberto"))?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                let state = fs::read_to_string(root.join(LOCK_STATE)).unwrap_or_default();
                bail!(tr!("{} já está {state}", game.title));
            }
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
        let lock = Self { file };
        // O launcher oficial também pode tê-lo aberto, e o Windows não deixa mexer
        // nos arquivos de um programa em uso.
        #[cfg(windows)]
        ensure!(
            !crate::sys::is_running_in(&game.path),
            tr!("{} já está aberto", game.title)
        );
        fs::write(root.join(LOCK_STATE), state)?;
        Ok(lock)
    }
}

/// Os dois viram nomes de pasta.
fn check_ids(app_name: &str, account: &str) -> Result<()> {
    for id in [app_name, account] {
        ensure!(
            !id.is_empty() && !id.starts_with('.') && !id.contains(['/', '\\', ':']),
            tr!("código inválido: {id:?}")
        );
    }
    Ok(())
}
