//! Comandos que instalam, conferem, reparam e atualizam.

use std::{collections::HashSet, path::PathBuf};

use crate::{
    accounts::Accounts,
    api::{
        achievements, http_client,
        launcher::{self, ManifestDownload},
    },
    config,
    download::install::{self as files, Options, Problem, Source, folder_name},
    installed::{Installed, Registry},
    launch::{GameLock, remove_homes},
    library::{self, GameEntry},
    manifest::Manifest,
    ui::{Ui, size},
};
use anyhow::{Context, Result, bail};

use super::{account_name, play::find_installed, sync_launcher};
use crate::i18n::{tr, translate};

/// Versão atual de um jogo na loja.
pub struct Release {
    pub manifest: Manifest,
    download: ManifestDownload,
}

/// O jogo pedido pelo código, que é como a janela pede, já está na última lista e
/// não exige consultar a biblioteca inteira.
async fn library_for(ui: &impl Ui, accounts: &Accounts, apps: &[&str]) -> Result<Vec<GameEntry>> {
    let cached = library::load_cached(&config::cache_dir()?);
    if apps
        .iter()
        .all(|app| cached.iter().any(|game| game.app_name == *app))
    {
        return Ok(cached);
    }
    load_library(ui, accounts).await
}

async fn load_library(ui: &impl Ui, accounts: &Accounts) -> Result<Vec<GameEntry>> {
    sync_launcher(ui, accounts).await;
    let result = library::sync_all(accounts).await?;
    for (_, message) in &result.failures {
        warning!(ui, "{message}");
    }
    Ok(result.games)
}

pub async fn fetch_release(accounts: &Accounts, game: &GameEntry) -> Result<Release> {
    // Qualquer dona serve para baixar; a padrão tem preferência.
    let account = accounts
        .default_id()?
        .filter(|id| game.owners.contains(id))
        .or_else(|| game.owners.first().cloned())
        .context(tr!("nenhuma conta possui este jogo"))?;
    let token = accounts.access_token(&account).await?;
    let download = launcher::fetch_manifest(
        &http_client()?,
        &token.access_token,
        launcher::BASE_URL,
        game,
    )
    .await?;
    Ok(Release {
        manifest: Manifest::parse(&download.bytes)?,
        download,
    })
}

pub async fn select(
    ui: &impl Ui,
    accounts: &Accounts,
    query: &str,
) -> Result<(GameEntry, Release)> {
    let games = library_for(ui, accounts, &[query]).await?;
    let game = library::find_game(&games, query)?.clone();
    let release = fetch_release(accounts, &game).await?;
    Ok((game, release))
}

pub async fn install(
    ui: &impl Ui,
    accounts: &Accounts,
    query: &str,
    dir: Option<PathBuf>,
    jobs: u8,
) -> Result<()> {
    let state = config::state_dir()?;
    let (game, release) = select(ui, accounts, query).await?;
    let manifest = &release.manifest;
    let registry = Registry::load(&state)?;
    let games_dir = match dir {
        Some(dir) => Some(std::path::absolute(dir)?),
        None => None,
    };
    let known = registry
        .games
        .get(&game.app_name)
        .filter(|known| known.path.is_dir());
    if let Some(known) = known.filter(|known| known.complete) {
        note!(
            ui,
            "{} já está instalado em {}; use `epic-rs update` para atualizar.",
            game.title,
            known.path.display()
        );
        return Ok(());
    }
    // Uma instalação interrompida continua na mesma pasta, salvo pedido contrário.
    let base = match &game.addon_of {
        Some(item) => Some(base_of(&registry, item, &game.title)?),
        None => None,
    };
    let path = match (&games_dir, known) {
        _ if base.is_some() => registry.games[base.as_ref().context(tr!("sem jogo"))?]
            .path
            .clone(),
        (None, Some(known)) => known.path.clone(),
        (chosen, _) => chosen
            .clone()
            .or(registry.games_dir)
            .map_or_else(config::default_games_dir, Ok)?
            .join(folder_name(&game.title, &game.app_name)),
    };
    if let Some((_, other)) = registry
        .games
        .iter()
        .find(|(app, other)| {
            **app != game.app_name && other.addon_of.is_none() && other.path == path
        })
        .filter(|_| base.is_none())
    {
        bail!(tr!("{} já é a pasta de {}", path.display(), other.title));
    }
    let record = Installed {
        title: game.title.clone(),
        version: manifest.build_version.clone(),
        path,
        launch_exe: manifest.launch_exe.clone(),
        launch_command: manifest.launch_command.clone(),
        complete: false,
        official: false,
        deployment_id: None,
        addon_of: base,
    };
    note!(ui, "{} → {}", game.title, record.path.display());
    note!(
        ui,
        "Download de {}; ocupa {}. Se parar no meio, repita o comando para continuar.",
        size(manifest.download_size()),
        size(manifest.install_size())
    );
    Registry::update(&state, |registry| {
        registry.games.insert(game.app_name.clone(), record.clone());
        if let Some(dir) = games_dir {
            registry.games_dir = Some(dir);
        }
    })
    .await?;
    let options = Options {
        jobs: jobs.into(),
        ..Options::default()
    };
    apply(ui, &game.app_name, &record, &release, &options).await?;
    note!(ui, "{} instalado e conferido.", game.title);
    Ok(())
}

/// Jogo instalado a que um complemento pertence, pelo código no catálogo.
fn base_of(registry: &Registry, item: &str, title: &str) -> Result<String> {
    let cached = library::load_cached(&config::cache_dir()?);
    let game = cached
        .iter()
        .find(|game| game.catalog_item_id == item)
        .with_context(|| tr!("nenhuma conta tem o jogo de {title}"))?;
    match registry.games.get(&game.app_name) {
        Some(base) if base.official => {
            bail!(tr!(
                "{} foi instalado pelo launcher oficial; baixe {title} por ele",
                game.title
            ))
        }
        Some(base) if base.complete => Ok(game.app_name.clone()),
        _ => bail!(tr!("instale {} antes de {title}", game.title)),
    }
}

/// Desiste de um download parado e apaga o que ele já tinha baixado. Uma
/// atualização cancelada deixa o jogo na versão que estava.
pub async fn cancel(ui: &impl Ui, query: &str) -> Result<()> {
    let state = config::state_dir()?;
    let registry = Registry::load(&state)?;
    let app = find_installed(&registry, query)?;
    let game = &registry.games[&app];
    if game.official {
        bail!(tr!("quem baixa este jogo é o launcher oficial"));
    }
    check_disk(game)?;
    let still_there = {
        let _lock = GameLock::acquire(game, &app, translate("com o download sendo cancelado"))?;
        tokio::task::block_in_place(|| files::discard(&game.place(&app)?))?
    };
    if !game.complete {
        if still_there {
            bail!(tr!(
                "o download já tinha terminado; continue para concluir a instalação"
            ));
        }
        Registry::update(&state, |registry| {
            registry.games.remove(&app);
        })
        .await?;
    }
    note!(ui, "Download de {} cancelado.", game.title);
    Ok(())
}

/// Com o disco desligado, os arquivos ficariam esquecidos nele.
fn check_disk(game: &Installed) -> Result<()> {
    let parent = game.path.parent().context(tr!("pasta inválida"))?;
    if !parent.is_dir() {
        bail!(tr!(
            "não achei {}; o disco está conectado?",
            parent.display()
        ));
    }
    Ok(())
}

/// Conquistas de um jogo na conta pedida, que precisa ter o jogo.
pub async fn achievements(
    ui: &impl Ui,
    accounts: &Accounts,
    query: &str,
    account: Option<String>,
) -> Result<()> {
    let games = library_for(ui, accounts, &[query]).await?;
    let game = library::find_game(&games, query)?;
    let account = match account {
        Some(account) => accounts.resolve(&account)?,
        None => accounts
            .default_id()?
            .filter(|id| game.owners.contains(id))
            .or_else(|| game.owners.first().cloned())
            .context(tr!("nenhuma conta possui este jogo"))?,
    };
    let token = accounts.access_token(&account).await?.access_token;
    let list = achievements::fetch(
        &http_client()?,
        achievements::BASE_URL,
        &token,
        &account,
        &game.namespace,
    )
    .await?;
    let done = list.iter().filter(|item| item.record.unlocked).count();
    note!(
        ui,
        "{}: {done} de {} conquistas de {}.",
        game.title,
        list.len(),
        account_name(accounts, &account)
    );
    for item in list {
        let mark = if item.record.unlocked { "✓" } else { " " };
        note!(ui, "{mark} {} — {}", item.title, item.description);
    }
    Ok(())
}

/// Apaga um jogo. Os saves deste PC só vão junto se `saves` for verdadeiro.
pub async fn uninstall(ui: &impl Ui, query: &str, saves: bool) -> Result<()> {
    let state = config::state_dir()?;
    let registry = Registry::load(&state)?;
    let app = find_installed(&registry, query)?;
    let game = &registry.games[&app];
    if game.official {
        bail!(tr!(
            "{} foi instalado pelo launcher oficial; desinstale por ele",
            game.title
        ));
    }
    check_disk(game)?;
    let left = {
        let _lock = GameLock::acquire(game, &app, translate("sendo desinstalado"))?;
        tokio::task::block_in_place(|| {
            let left = files::uninstall(&game.place(&app)?)?;
            if saves && game.addon_of.is_none() {
                remove_homes(game, &app)?;
            }
            anyhow::Ok(left)
        })?
    };
    Registry::update(&state, |registry| {
        registry.games.remove(&app);
        registry
            .games
            .retain(|_, game| game.addon_of.as_ref() != Some(&app));
        if saves {
            registry.choices.remove(&app);
        }
    })
    .await?;
    note!(ui, "{} desinstalado.", game.title);
    if cfg!(windows) && saves {
        note!(
            ui,
            "Apaguei as cópias de saves do epic-rs. Os que o jogo deixou na sua pasta de usuário continuam lá."
        );
    }
    if left > 0 {
        warning!(
            ui,
            "Sobraram {} em {}: são arquivos que não vieram com o jogo, como mods.",
            size(left),
            game.path.display()
        );
    }
    Ok(())
}

/// Leva a pasta do jogo para a versão dada e anota o resultado.
async fn apply(
    ui: &impl Ui,
    app: &str,
    game: &Installed,
    release: &Release,
    options: &Options,
) -> Result<()> {
    let manifest = &release.manifest;
    let _lock = GameLock::acquire(game, app, translate("sendo instalado ou atualizado"))?;
    let result = files::install(
        Source {
            http: &http_client()?,
            servers: &release.download.servers,
            manifest,
            manifest_bytes: &release.download.bytes,
        },
        &game.place(app)?,
        options,
        &|progress| ui.progress(progress),
    )
    .await;
    ui.progress_end();
    result?;
    let record = Installed {
        version: manifest.build_version.clone(),
        launch_exe: manifest.launch_exe.clone(),
        launch_command: manifest.launch_command.clone(),
        complete: true,
        ..game.clone()
    };
    Registry::update(&config::state_dir()?, |registry| {
        registry.games.insert(app.to_owned(), record);
    })
    .await
}

/// Jogo instalado, com o manifest da versão que está no disco.
fn installed(query: &str) -> Result<(String, Installed, Vec<u8>)> {
    let registry = Registry::load(&config::state_dir()?)?;
    let app = find_installed(&registry, query)?;
    let game = registry.games[&app].clone();
    if game.official {
        bail!(tr!(
            "{} é cuidado pelo launcher oficial; use-o para isso",
            game.title
        ));
    }
    let bytes = files::installed_manifest(&game.place(&app)?)?.with_context(|| {
        tr!(
            "a instalação de {} não terminou; repita `epic-rs install`",
            game.title
        )
    })?;
    if files::is_mixed(&game.place(&app)?) {
        bail!(tr!(
            "a atualização de {} parou no meio; rode `epic-rs update` para terminar",
            game.title
        ));
    }
    Ok((app, game, bytes))
}

fn find_problems(
    ui: &impl Ui,
    app: &str,
    game: &Installed,
    manifest: &Manifest,
) -> Result<Vec<Problem>> {
    note!(
        ui,
        "Conferindo {} ({})...",
        game.title,
        size(manifest.install_size())
    );
    let problems = files::verify(&game.place(app)?, manifest, &|progress| {
        ui.progress(progress)
    });
    ui.progress_end();
    let problems = problems?;
    for problem in &problems {
        let label = match problem {
            Problem::Missing(_) => translate("falta "),
            Problem::Changed(_) => translate("mudou "),
        };
        note!(ui, "  {label} {}", problem.path().display());
    }
    Ok(problems)
}

pub fn verify(ui: &impl Ui, query: &str) -> Result<()> {
    let (app, game, bytes) = installed(query)?;
    let manifest = Manifest::parse(&bytes)?;
    let problems = find_problems(ui, &app, &game, &manifest)?;
    if !problems.is_empty() {
        bail!(tr!(
            "{} de {} arquivos com problema; `epic-rs repair` baixa de novo",
            problems.len(),
            manifest.files.len()
        ));
    }
    note!(ui, "Os {} arquivos estão certos.", manifest.files.len());
    Ok(())
}

pub async fn repair(ui: &impl Ui, accounts: &Accounts, query: &str) -> Result<()> {
    let (app, game, bytes) = installed(query)?;
    let manifest = Manifest::parse(&bytes)?;
    let damaged: HashSet<PathBuf> =
        tokio::task::block_in_place(|| find_problems(ui, &app, &game, &manifest))?
            .iter()
            .map(|problem| problem.path().to_owned())
            .collect();
    if damaged.is_empty() {
        note!(ui, "Nada para reparar.");
        return Ok(());
    }
    // O reparo mantém a versão instalada; da loja só interessam os servidores.
    let games = library_for(ui, accounts, &[&app]).await?;
    let current = fetch_release(accounts, library::find_game(&games, &app)?).await?;
    let release = Release {
        manifest,
        download: ManifestDownload {
            bytes,
            servers: current.download.servers,
        },
    };
    let count = damaged.len();
    let options = Options {
        damaged,
        ..Options::default()
    };
    apply(ui, &app, &game, &release, &options).await?;
    note!(ui, "{count} arquivo(s) de {} reparado(s).", game.title);
    Ok(())
}

pub async fn update(
    ui: &impl Ui,
    accounts: &Accounts,
    query: Option<&str>,
    check: bool,
) -> Result<()> {
    let registry = Registry::load(&config::state_dir()?)?;
    let apps: Vec<String> = match query {
        Some(query) => vec![find_installed(&registry, query)?],
        None => registry
            .games
            .iter()
            .filter(|(_, game)| game.complete && !game.official)
            .map(|(app, _)| app.clone())
            .collect(),
    };
    if apps.is_empty() {
        note!(ui, "Nenhum jogo instalado pelo epic-rs.");
        return Ok(());
    }
    let wanted: Vec<&str> = apps.iter().map(String::as_str).collect();
    let library = library_for(ui, accounts, &wanted).await?;
    let mut failures = 0;
    // Um jogo com problema não impede os outros.
    for app in apps {
        let game = &registry.games[&app];
        if let Err(error) = update_one(ui, accounts, &library, &app, game, check).await {
            failures += 1;
            warning!(ui, "{}: {error:#}", game.title);
        }
    }
    if failures > 0 {
        bail!(tr!("{failures} jogo(s) não foram atualizados"));
    }
    Ok(())
}

async fn update_one(
    ui: &impl Ui,
    accounts: &Accounts,
    library: &[GameEntry],
    app: &str,
    game: &Installed,
    check: bool,
) -> Result<()> {
    if game.official {
        bail!(tr!("quem atualiza este jogo é o launcher oficial"));
    }
    let place = game.place(app)?;
    let bytes = files::installed_manifest(&place)?
        .context(tr!("a instalação não terminou; repita `epic-rs install`"))?;
    let release = fetch_release(accounts, library::find_game(library, app)?).await?;
    let same = release.download.bytes == bytes;
    if same && !files::is_mixed(&place) {
        note!(ui, "{} está em dia ({}).", game.title, game.version);
        return Ok(());
    }
    note!(
        ui,
        "{}: {} → {}, até {} para baixar.",
        game.title,
        game.version,
        release.manifest.build_version,
        size(files::update_size(
            &Manifest::parse(&bytes)?,
            &release.manifest
        ))
    );
    if check {
        return Ok(());
    }
    apply(ui, app, game, &release, &Options::default()).await?;
    note!(ui, "{} atualizado.", game.title);
    Ok(())
}

/// A loja tem outra versão deste jogo, ou há uma troca por terminar?
pub async fn has_update(accounts: &Accounts, entry: &GameEntry, game: &Installed) -> Result<bool> {
    let place = game.place(&entry.app_name)?;
    let Some(bytes) = files::installed_manifest(&place)? else {
        return Ok(false);
    };
    Ok(files::is_mixed(&place) || fetch_release(accounts, entry).await?.download.bytes != bytes)
}
