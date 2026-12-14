//! Biblioteca unificada: junta os jogos de todas as contas e resolve os nomes.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::Path,
};

use anyhow::{Context, Result, bail};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::i18n::tr;
use crate::{
    accounts::Accounts,
    api::{
        catalog::{self, CatalogItem},
        http_client, library,
    },
    gog, itch, storage,
};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameEntry {
    pub title: String,
    pub app_name: String,
    pub catalog_item_id: String,
    pub namespace: String,
    /// Ids das contas que possuem este jogo.
    pub owners: BTreeSet<String>,
    #[serde(default)]
    pub tall_image: Option<String>,
    #[serde(default)]
    pub wide_image: Option<String>,
    #[serde(default)]
    pub cloud_saves: bool,
    /// Complemento ou pacote interno, que não faz sentido mostrar como jogo.
    #[serde(default)]
    pub hidden: bool,
    /// Nos complementos, o código do jogo no catálogo.
    #[serde(default)]
    pub addon_of: Option<String>,
}

/// Se o código de uma conta ou de um jogo é da Epic, e não de outra loja.
pub fn is_epic(id: &str) -> bool {
    !gog::is_gog(id) && !itch::is_itch(id)
}

/// Última lista guardada. Vazia se não houver ou estiver ilegível.
pub fn load_cached(cache_dir: &Path) -> Vec<GameEntry> {
    fs::read(cache_dir.join("library.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub fn save_cached(cache_dir: &Path, games: &[GameEntry]) -> Result<()> {
    storage::write_private(&cache_dir.join("library.json"), &games)
}

/// Resultado da sincronização.
pub struct SyncResult {
    pub games: Vec<GameEntry>,
    /// Contas que falharam (id, mensagem).
    pub failures: Vec<(String, String)>,
}

/// Biblioteca de uma conta, com o token usado para consultá-la.
pub struct AccountLibrary {
    pub account: String,
    pub access_token: String,
    pub items: Vec<library::LibraryItem>,
}

/// Busca a biblioteca de todas as contas em paralelo. Devolve também as falhas.
pub async fn fetch_all(
    http: &Client,
    accounts: &Accounts,
) -> Result<(Vec<AccountLibrary>, Vec<(String, String)>)> {
    let mut handles = Vec::new();
    for id in accounts.ids()? {
        let (http, accounts, account) = (http.clone(), accounts.clone(), id.clone());
        let task = tokio::spawn(async move {
            let access_token = accounts.access_token(&account).await?.access_token;
            let items = library::fetch_library(&http, &access_token).await?;
            anyhow::Ok(AccountLibrary {
                account,
                access_token,
                items,
            })
        });
        handles.push((id, task));
    }
    let (mut libraries, mut failures) = (Vec::new(), Vec::new());
    for (id, handle) in handles {
        match handle.await? {
            Ok(library) => libraries.push(library),
            Err(error) => {
                let message = format!("{error:#}");
                warn!("falha ao buscar biblioteca: {message}");
                failures.push((id, message));
            }
        }
    }
    Ok((libraries, failures))
}

/// A biblioteca de todas as contas, de todas as lojas. `known` é a última lista.
pub async fn sync_all(accounts: &Accounts, known: &[GameEntry]) -> Result<SyncResult> {
    // Uma loja fora do ar não pode esconder os jogos da outra.
    let (epic, gog, itch) = tokio::join!(
        sync_epic(accounts),
        sync_gog(accounts, known),
        sync_itch(accounts)
    );
    let mut result = epic?;
    for other in [gog?, itch?] {
        result.games.extend(other.games);
        result.failures.extend(other.failures);
    }
    result.games.sort_by_key(|game| game.title.to_lowercase());
    Ok(result)
}

async fn sync_itch(accounts: &Accounts) -> Result<SyncResult> {
    let accounts = accounts.itch();
    let (mut owned, mut failures) = (Vec::new(), Vec::new());
    for id in accounts.ids()? {
        match accounts.library(&id).await {
            Ok(games) => owned.push((id, games)),
            Err(error) => failures.push((id, format!("{error:#}"))),
        }
    }
    Ok(SyncResult {
        games: itch::api::entries(owned),
        failures,
    })
}

async fn sync_gog(accounts: &Accounts, known: &[GameEntry]) -> Result<SyncResult> {
    let accounts = accounts.gog();
    let (mut owned, mut failures) = (Vec::new(), Vec::new());
    for id in accounts.ids()? {
        match accounts.library(&id).await {
            Ok(games) => owned.push((id, games)),
            Err(error) => failures.push((id, format!("{error:#}"))),
        }
    }
    let http = http_client()?;
    let games = gog::library::entries(&http, gog::library::API_URL, owned, known).await;
    Ok(SyncResult { games, failures })
}

/// Junta a biblioteca das contas da Epic numa lista só, com os nomes dos jogos.
async fn sync_epic(accounts: &Accounts) -> Result<SyncResult> {
    let http = http_client()?;
    let (all_items, failures) = fetch_all(&http, accounts).await?;

    // Juntar por app_name, coletar namespaces e catalog_ids para buscar nomes
    // Chave: app_name → (namespace, catalog_item_id, owners)
    let mut merged: BTreeMap<String, (String, String, BTreeSet<String>)> = BTreeMap::new();
    for library in &all_items {
        for item in &library.items {
            merged
                .entry(item.app_name.clone())
                .or_insert_with(|| {
                    (
                        item.namespace.clone(),
                        item.catalog_item_id.clone(),
                        BTreeSet::new(),
                    )
                })
                .2
                .insert(library.account.clone());
        }
    }

    // Qualquer conta serve para consultar o catálogo.
    let details = match all_items.first() {
        Some(AccountLibrary { access_token, .. }) => {
            let ids: Vec<&str> = merged.values().map(|(_, id, _)| id.as_str()).collect();
            catalog::fetch(&http, access_token, catalog::BASE_URL, &ids).await?
        }
        None => HashMap::new(),
    };

    // Montar a lista final
    let mut games: Vec<GameEntry> = Vec::new();
    for (app_name, (namespace, catalog_item_id, owners)) in merged {
        let item = details.get(&catalog_item_id);
        games.push(GameEntry {
            title: item.map_or_else(|| app_name.clone(), |item| item.title.clone()),
            tall_image: item.and_then(CatalogItem::tall_image).map(str::to_owned),
            wide_image: item.and_then(CatalogItem::wide_image).map(str::to_owned),
            cloud_saves: item.is_some_and(|item| item.save_rules().is_some()),
            addon_of: item.and_then(CatalogItem::addon_of).map(str::to_owned),
            hidden: item.is_some_and(|item| !item.is_game()),
            app_name,
            catalog_item_id,
            namespace,
            owners,
        });
    }
    games.sort_by_key(|a| a.title.to_lowercase());

    Ok(SyncResult { games, failures })
}

/// Acha um jogo pelo código, pelo nome ou por um trecho do nome.
pub fn find_game<'a>(games: &'a [GameEntry], query: &str) -> Result<&'a GameEntry> {
    let wanted = query.trim().to_lowercase();
    if wanted.is_empty() {
        bail!(tr!("diga o nome do jogo"));
    }
    if let Some(game) = games.iter().find(|game| game.app_name == query) {
        return Ok(game);
    }
    let matching = |test: &dyn Fn(&str) -> bool| -> Vec<&'a GameEntry> {
        games
            .iter()
            .filter(|game| test(&game.title.to_lowercase()))
            .collect()
    };
    let mut found = matching(&|title| title == wanted);
    if found.is_empty() {
        found = matching(&|title| title.contains(&wanted));
    }
    if found.len() > 1 {
        let options: Vec<String> = found
            .iter()
            .map(|game| format!("  {}  ({})", game.title, game.app_name))
            .collect();
        bail!(tr!(
            "mais de um jogo combina com \"{query}\"; use o código entre parênteses:\n{}",
            options.join("\n")
        ));
    }
    found
        .pop()
        .with_context(|| tr!("nenhum jogo seu combina com \"{query}\"; veja `epic-rs list`"))
}
