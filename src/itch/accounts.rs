//! Contas da itch.io conectadas: um arquivo por conta, com a chave que a pessoa criou.

use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, anyhow, ensure};
use serde::{Deserialize, Serialize};

use super::{PREFIX, api};
use crate::i18n::tr;
use crate::{api::http_client, storage};

#[derive(Clone)]
pub struct Accounts {
    dir: PathBuf,
    /// Endereço trocável nos testes.
    base: String,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    key: String,
    name: String,
}

impl Accounts {
    pub fn new(config_dir: &Path) -> Self {
        // Para experimentar o programa com uma loja de mentira.
        let test = std::env::var("EPIC_RS_ITCH").ok();
        let test = test.filter(|_| cfg!(debug_assertions));
        Self::with_server(config_dir, test.as_deref().unwrap_or(api::BASE_URL))
    }

    pub fn with_server(config_dir: &Path, base: &str) -> Self {
        Self {
            dir: config_dir.join("itch"),
            base: base.to_owned(),
        }
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    /// Contas conectadas, como `itch-<número>`.
    pub fn ids(&self) -> Result<Vec<String>> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(error).with_context(|| tr!("não consegui ler {}", self.dir.display()));
            }
        };
        let mut ids = Vec::new();
        for entry in entries {
            let name = entry?.file_name();
            let id = name.to_str().and_then(|name| name.strip_suffix(".json"));
            ids.extend(
                id.filter(|id| id.parse::<u64>().is_ok())
                    .map(|id| format!("{PREFIX}{id}")),
            );
        }
        ids.sort();
        Ok(ids)
    }

    /// Só números: o resto poderia sair da pasta.
    fn path(&self, id: &str) -> Result<PathBuf> {
        let number: u64 = id
            .strip_prefix(PREFIX)
            .unwrap_or(id)
            .parse()
            .context(tr!("a itch.io respondeu num formato inesperado"))?;
        Ok(self.dir.join(format!("{number}.json")))
    }

    fn load(&self, id: &str) -> Result<Saved> {
        let bytes = storage::read_secret(&self.path(id)?)?
            .with_context(|| tr!("a conta {id} não está conectada"))?;
        // O erro original poderia citar a chave.
        serde_json::from_slice(&bytes).map_err(|_| {
            anyhow!(tr!(
                "a itch.io recusou a chave; crie outra e conecte a conta de novo"
            ))
        })
    }

    pub fn name(&self, id: &str) -> Result<String> {
        Ok(self.load(id)?.name)
    }

    pub fn key(&self, id: &str) -> Result<String> {
        Ok(self.load(id)?.key)
    }

    /// Confere a chave com a itch.io e guarda a conta. Devolve o código dela.
    pub async fn add(&self, key: &str) -> Result<String> {
        let key = key.trim();
        ensure!(
            !key.is_empty() && key.bytes().all(|byte| byte.is_ascii_graphic()),
            tr!("cole a chave que a itch.io mostrou")
        );
        let (number, name) = api::profile(&http_client()?, &self.base, key).await?;
        let id = format!("{PREFIX}{number}");
        storage::write_secret(
            &self.path(&id)?,
            &Saved {
                key: key.to_owned(),
                name,
            },
        )?;
        Ok(id)
    }

    /// Esquece a conta neste computador. A chave continua valendo até a pessoa a
    /// apagar no site.
    pub fn remove(&self, id: &str) -> Result<()> {
        let path = self.path(id)?;
        fs::remove_file(&path).with_context(|| tr!("não consegui apagar {}", path.display()))
    }

    pub async fn library(&self, id: &str) -> Result<Vec<api::Game>> {
        api::owned(&http_client()?, &self.base, &self.key(id)?).await
    }

    pub async fn purchase(&self, id: &str, game: u64) -> Result<Option<api::Game>> {
        api::purchase(&http_client()?, &self.base, &self.key(id)?, game).await
    }
}
