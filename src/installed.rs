//! Registro dos jogos instalados e da última pasta usada.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::i18n::tr;
use crate::{download::install::Place, storage};

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Registry {
    /// Pasta onde os próximos jogos serão instalados.
    #[serde(default)]
    pub games_dir: Option<PathBuf>,
    /// Código do jogo → instalação.
    #[serde(default)]
    pub games: BTreeMap<String, Installed>,
    /// Código do jogo → como abrir.
    #[serde(default)]
    pub choices: BTreeMap<String, Choice>,
    /// Código do jogo → quando foi aberto pela última vez.
    #[serde(default)]
    pub last_played: BTreeMap<String, DateTime<Utc>>,
    /// Código do jogo → segundos jogados pelo epic-rs, que a Epic não conhece.
    #[serde(default)]
    pub played: BTreeMap<String, u64>,
    /// Último Proton escolhido, sugerido para os próximos jogos.
    #[serde(default)]
    pub last_proton: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub account: String,
    pub proton: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installed {
    pub title: String,
    pub version: String,
    pub path: PathBuf,
    pub launch_exe: String,
    pub launch_command: String,
    /// Falso enquanto o download não terminou.
    pub complete: bool,
    /// Instalado e atualizado pelo launcher oficial.
    #[serde(default)]
    pub official: bool,
    /// Versão dos serviços online que o jogo deve usar, se a Epic indicar.
    #[serde(default)]
    pub deployment_id: Option<String>,
    /// Código do jogo a que este complemento pertence.
    #[serde(default)]
    pub addon_of: Option<String>,
}

impl Installed {
    /// Onde estão os arquivos de `app_name`, que é o código desta instalação.
    pub fn place(&self, app_name: &str) -> Result<Place> {
        match self.addon_of {
            Some(_) => Place::addon(&self.path, app_name),
            None => Ok(Place::from(&self.path)),
        }
    }
}

impl Registry {
    pub fn load(state_dir: &Path) -> Result<Self> {
        let path = state_dir.join("installed.json");
        match storage::read_private(&path)? {
            Some(bytes) => serde_json::from_slice(&bytes)
                .with_context(|| tr!("{} está corrompido", path.display())),
            None => Ok(Self::default()),
        }
    }

    /// Lê, altera e grava com trava, para duas instalações não se atropelarem.
    pub async fn update(state_dir: &Path, change: impl FnOnce(&mut Self)) -> Result<()> {
        let _lock = storage::lock(state_dir.join("installed.lock")).await?;
        let mut registry = Self::load(state_dir)?;
        change(&mut registry);
        storage::write_private(&state_dir.join("installed.json"), &registry)
    }
}
