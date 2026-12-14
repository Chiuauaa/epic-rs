use std::path::PathBuf;

use anyhow::{Context, Result};

use crate::i18n::tr;

/// Pasta de configuração: `$XDG_CONFIG_HOME/epic-rs` ou `~/.config/epic-rs`; no
/// Windows, `%APPDATA%\epic-rs`.
pub fn config_dir() -> Result<PathBuf> {
    Ok(base_dir("XDG_CONFIG_HOME", ".config", "APPDATA")?.join("epic-rs"))
}

/// Pasta de estado: `$XDG_STATE_HOME/epic-rs` ou `~/.local/state/epic-rs`; no
/// Windows, `%LOCALAPPDATA%\epic-rs\estado`.
pub fn state_dir() -> Result<PathBuf> {
    app_dir("XDG_STATE_HOME", ".local/state", "estado")
}

/// Pasta de cache: `$XDG_CACHE_HOME/epic-rs` ou `~/.cache/epic-rs`; no Windows,
/// `%LOCALAPPDATA%\epic-rs\cache`.
pub fn cache_dir() -> Result<PathBuf> {
    app_dir("XDG_CACHE_HOME", ".cache", "cache")
}

/// Onde os programas guardam dados: `$XDG_DATA_HOME` ou `~/.local/share`; no
/// Windows, `%ProgramData%`.
pub fn data_dir() -> Result<PathBuf> {
    base_dir("XDG_DATA_HOME", ".local/share", "ProgramData")
}

/// Onde instalar os jogos quando o usuário ainda não escolheu.
pub fn default_games_dir() -> Result<PathBuf> {
    Ok(home()?.join("Games"))
}

/// No Windows as duas pastas ficam no mesmo lugar, então cada uma tem um nome.
fn app_dir(variable: &str, fallback: &str, name: &str) -> Result<PathBuf> {
    let dir = base_dir(variable, fallback, "LOCALAPPDATA")?.join("epic-rs");
    let shared = cfg!(windows) && absolute(variable).is_none();
    Ok(if shared { dir.join(name) } else { dir })
}

fn base_dir(variable: &str, fallback: &str, windows: &str) -> Result<PathBuf> {
    if let Some(path) = absolute(variable) {
        return Ok(path);
    }
    if cfg!(windows) {
        return absolute(windows).with_context(|| tr!("o Windows não definiu {windows}"));
    }
    Ok(home()?.join(fallback))
}

pub fn home() -> Result<PathBuf> {
    let variable = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    absolute(variable)
        .with_context(|| tr!("não encontrei a pasta do usuário ({variable} não está definida)"))
}

fn absolute(variable: &str) -> Option<PathBuf> {
    std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}
