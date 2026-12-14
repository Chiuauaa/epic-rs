use std::path::PathBuf;

use anyhow::{Context, Result};
use epic_rs::config;
use epic_rs::i18n::tr;
use tokio::net::{UnixListener, UnixStream};

pub struct Claim(UnixListener);

/// `None` se já havia uma janela, que foi chamada.
pub async fn claim() -> Result<Option<Claim>> {
    let path = socket_path()?;
    if UnixStream::connect(&path).await.is_ok() {
        return Ok(None);
    }
    // Sobra de uma execução que não terminou direito.
    let _ = std::fs::remove_file(&path);
    UnixListener::bind(&path)
        .map(|listener| Some(Claim(listener)))
        .with_context(|| tr!("não consegui criar {}", path.display()))
}

impl Claim {
    pub async fn listen(self, called: impl Fn()) {
        while self.0.accept().await.is_ok() {
            called();
        }
    }
}

pub fn release() {
    if let Ok(path) = socket_path() {
        let _ = std::fs::remove_file(path);
    }
}

fn socket_path() -> Result<PathBuf> {
    let dir = match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => config::state_dir()?,
    };
    Ok(dir.join("epic-rs.sock"))
}
