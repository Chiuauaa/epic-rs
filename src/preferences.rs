//! Preferências da pessoa, guardadas em `preferences.json`.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::i18n::{self, Language, tr};
use crate::storage;
use crate::theme::Theme;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    /// Baixa as atualizações dos jogos instalados sem perguntar.
    pub auto_update: bool,
    /// Em bytes por segundo; zero é sem limite.
    pub speed_limit: u64,
    /// Para os downloads enquanto um jogo está aberto.
    pub pause_while_playing: bool,
    /// Horas do dia entre as quais se pode baixar; iguais é o dia todo.
    pub download_from: u8,
    pub download_until: u8,
    /// Jogos baixados ao mesmo tempo.
    pub parallel: u8,
    /// Fechar a janela deixa o programa na bandeja.
    pub close_to_tray: bool,
    pub notifications: bool,
    /// Os amigos veem quando o epic-rs está aberto.
    pub appear_online: bool,
    pub favorites: BTreeSet<String>,
    /// Nome da coleção → códigos dos jogos.
    pub collections: BTreeMap<String, BTreeSet<String>>,
    pub sort: Sort,
    /// Sem escolha, vale o idioma do sistema.
    pub language: Option<Language>,
    pub theme: Theme,
    /// O último que a pessoa montou ou importou, para voltar a ele.
    pub own_theme: Option<Theme>,
    /// Imagem atrás da janela; fica fora do tema, que pode ser compartilhado.
    pub backdrop: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sort {
    #[default]
    Title,
    LastPlayed,
    MostPlayed,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            auto_update: true,
            speed_limit: 0,
            pause_while_playing: true,
            download_from: 0,
            download_until: 0,
            parallel: 1,
            close_to_tray: true,
            notifications: true,
            appear_online: false,
            favorites: BTreeSet::new(),
            collections: BTreeMap::new(),
            sort: Sort::default(),
            language: None,
            theme: Theme::default(),
            own_theme: None,
            backdrop: None,
        }
    }
}

impl Preferences {
    /// Aplica o idioma escolhido, ou o do sistema, ao programa todo.
    pub fn apply_language(&self) {
        i18n::set(self.language.unwrap_or_else(Language::system));
    }

    /// Põe o jogo na coleção, ou o tira dela. Uma coleção vazia deixa de existir.
    pub fn toggle_collection(&mut self, name: &str, app: &str) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        let games = self.collections.entry(name.to_owned()).or_default();
        if !games.remove(app) {
            games.insert(app.to_owned());
        }
        self.collections.retain(|_, games| !games.is_empty());
    }

    pub fn toggle_favorite(&mut self, app: &str) {
        if !self.favorites.remove(app) {
            self.favorites.insert(app.to_owned());
        }
    }

    pub fn load(config_dir: &Path) -> Result<Self> {
        let path = config_dir.join("preferences.json");
        match storage::read_private(&path)? {
            Some(bytes) => serde_json::from_slice(&bytes)
                .with_context(|| tr!("{} está corrompido", path.display())),
            None => Ok(Self::default()),
        }
    }

    /// Lê, altera e grava com trava. Devolve como ficou.
    pub async fn update(config_dir: &Path, change: impl FnOnce(&mut Self)) -> Result<Self> {
        let _lock = storage::lock(config_dir.join("preferences.lock")).await?;
        let mut preferences = Self::load(config_dir)?;
        change(&mut preferences);
        storage::write_private(&config_dir.join("preferences.json"), &preferences)?;
        Ok(preferences)
    }

    /// Se a esta hora do dia se pode baixar. O intervalo pode passar da meia-noite.
    pub fn may_download_at(&self, hour: u32) -> bool {
        let (from, until) = (
            u32::from(self.download_from),
            u32::from(self.download_until),
        );
        match from.cmp(&until) {
            std::cmp::Ordering::Equal => true,
            std::cmp::Ordering::Less => (from..until).contains(&hour),
            std::cmp::Ordering::Greater => hour >= from || hour < until,
        }
    }
}
