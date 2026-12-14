//! Comandos que instalam, conferem, reparam e atualizam.

use std::{
    collections::{BTreeSet, HashSet},
    path::PathBuf,
};

use crate::{
    accounts::Accounts,
    api::{
        achievements::{self, Achievement},
        http_client,
        launcher::{self, ManifestDownload},
        parts::{self, Part, Parts},
    },
    config,
    download::install::{self as files, Options, Problem, Source, folder_name},
    gog::{
        self,
        download::{self, Links},
    },
    installed::{Installed, Registry},
    itch::is_itch,
    launch::{GameLock, remove_homes},
    library::{self, GameEntry},
    manifest::Manifest,
    ui::{Question, Ui, size},
};
use anyhow::{Context, Result, bail};

use super::{account_name, itch, play::find_installed, sync_launcher};
use crate::i18n::{tr, translate};

/// Versão atual de um jogo na loja.
pub struct Release {
    pub manifest: Manifest,
    download: ManifestDownload,
    /// Na GOG os endereços vencem, e quem os pede é isto.
    links: Option<Links>,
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
    let result = library::sync_all(accounts, &library::load_cached(&config::cache_dir()?)).await?;
    for (_, message) in &result.failures {
        warning!(ui, "{message}");
    }
    Ok(result.games)
}

pub async fn fetch_release(accounts: &Accounts, game: &GameEntry) -> Result<Release> {
    if is_itch(&game.app_name) {
        bail!(tr!(
            "os jogos da itch.io só mostram os arquivos depois de instalados"
        ));
    }
    if gog::is_gog(&game.app_name) {
        return fetch_gog(accounts, game).await;
    }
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
        links: None,
    })
}

/// O que a página de um jogo mostra antes de instalar.
pub struct Summary {
    pub download: u64,
    /// `None` se a loja não diz.
    pub installed: Option<u64>,
    pub has_parts: bool,
    pub has_components: bool,
}

/// Quanto ocupa o que está instalado.
fn installed_size(app: &str) -> Result<Option<u64>> {
    let registry = Registry::load(&config::state_dir()?)?;
    let Some(game) = registry.games.get(app) else {
        return Ok(None);
    };
    let bytes = files::installed_manifest(&game.place(app)?)?;
    let manifest = bytes.map(|bytes| Manifest::parse(&bytes)).transpose()?;
    Ok(manifest.map(|manifest| manifest.install_size()))
}

pub async fn summary(accounts: &Accounts, game: &GameEntry) -> Result<Summary> {
    if is_itch(&game.app_name) {
        return Ok(Summary {
            download: itch::download_size(accounts, game).await?,
            installed: installed_size(&game.app_name)?,
            has_parts: false,
            has_components: false,
        });
    }
    let release = fetch_release(accounts, game).await?;
    // Sem a lista, vale o tamanho do jogo inteiro.
    let tags = release.suggested().await.ok().flatten();
    let (download, installed) = release.sizes(tags.as_ref());
    Ok(Summary {
        download,
        installed: Some(installed),
        has_parts: release.has_parts(),
        has_components: release.manifest.has_components(),
    })
}

impl Release {
    /// O jogo tem partes que a pessoa pode escolher?
    pub fn has_parts(&self) -> bool {
        self.download.parts.exist()
    }

    /// Tamanho do download e espaço ocupado, com estas partes.
    pub fn sizes(&self, tags: Option<&BTreeSet<String>>) -> (u64, u64) {
        let Some(tags) = tags else {
            return (self.manifest.download_size(), self.manifest.install_size());
        };
        let mut manifest = self.manifest.clone();
        manifest.keep(tags);
        (manifest.download_size(), manifest.install_size())
    }

    /// As partes que vêm marcadas. `None` é o jogo inteiro.
    pub async fn suggested(&self) -> Result<Option<BTreeSet<String>>> {
        if !self.has_parts() {
            return Ok(None);
        }
        Ok(Some(parts::tags(&self.parts().await?, |part| {
            part.suggested
        })))
    }

    pub async fn parts(&self) -> Result<Vec<Part>> {
        self.download.parts.fetch(&http_client()?).await
    }
}

/// Pergunta quais partes baixar. `current` é a escolha anterior, se houver.
async fn choose_parts(
    ui: &impl Ui,
    title: &str,
    release: &Release,
    current: Option<&BTreeSet<String>>,
    can_assume: bool,
) -> Result<Option<BTreeSet<String>>> {
    if !release.has_parts() {
        return Ok(None);
    }
    let list = release.parts().await?;
    let mut marked: Vec<bool> = list
        .iter()
        .map(|part| match current {
            Some(tags) if !part.hidden => part
                .tags
                .iter()
                .all(|tag| tag.is_empty() || tags.contains(tag)),
            _ => part.suggested,
        })
        .collect();
    let optional: Vec<usize> = (0..list.len())
        .filter(|&index| !list[index].required && !list[index].hidden)
        .collect();
    let chosen = |marked: &[bool]| {
        let part = |part: &Part| {
            let index = list.iter().position(|other| std::ptr::eq(other, part));
            index.is_some_and(|index| marked[index])
        };
        parts::tags(&list, part)
    };
    if optional.is_empty() {
        return Ok(Some(chosen(&marked)));
    }
    let required = parts::tags(&list, |_| false);
    let (_, base) = release.sizes(Some(&required));
    // Quanto cada parte acrescenta ao obrigatório.
    let extra: Vec<u64> = optional
        .iter()
        .map(|&index| {
            let mut tags = required.clone();
            tags.extend(list[index].tags.iter().cloned());
            release.sizes(Some(&tags)).1.saturating_sub(base)
        })
        .collect();
    loop {
        let tags = chosen(&marked);
        let (download, installed) = release.sizes(Some(&tags));
        let mut options: Vec<String> = optional
            .iter()
            .zip(&extra)
            .map(|(&index, extra)| {
                let mark = if marked[index] { "✓  " } else { "" };
                format!("{mark}{} · {}", list[index].title, size(*extra))
            })
            .collect();
        options.push(translate("Concluir").into());
        let answer = ui
            .choose(Question {
                title: tr!(
                    "Partes de {title}. Download de {}; ocupa {}.",
                    size(download),
                    size(installed)
                ),
                suggested: options.len() - 1,
                options,
                can_assume,
            })
            .await?;
        match optional.get(answer) {
            Some(&index) => marked[index] = !marked[index],
            None => return Ok(Some(tags)),
        }
    }
}

/// Troca as partes de um jogo instalado, e já o deixa na versão atual.
pub async fn change_parts(ui: &impl Ui, accounts: &Accounts, query: &str) -> Result<()> {
    let registry = Registry::load(&config::state_dir()?)?;
    let app = find_installed(&registry, query)?;
    let game = &registry.games[&app];
    if game.official {
        bail!(tr!(
            "{} é cuidado pelo launcher oficial; use-o para isso",
            game.title
        ));
    }
    let place = game.place(&app)?;
    let bytes = files::installed_manifest(&place)?
        .context(tr!("a instalação não terminou; repita `epic-rs install`"))?;
    let games = library_for(ui, accounts, &[&app]).await?;
    let release = fetch_release(accounts, library::find_game(&games, &app)?).await?;
    if !release.has_parts() {
        bail!(tr!("{} não tem partes opcionais", game.title));
    }
    let current = files::chosen_tags(&place)?;
    // Sem escolha guardada, o jogo está inteiro no disco.
    let everything = || {
        let files = release.manifest.files.iter();
        files.flat_map(|file| file.install_tags.clone()).collect()
    };
    let before = current.clone().unwrap_or_else(everything);
    let tags = choose_parts(ui, &game.title, &release, Some(&before), false).await?;
    let unchanged = tags.as_ref() == Some(&before) && release.download.bytes == bytes;
    if unchanged && !files::is_mixed(&place) {
        note!(ui, "Nada mudou em {}.", game.title);
        return Ok(());
    }
    let options = Options {
        tags,
        ..Options::default()
    };
    apply(ui, &app, game, &release, &options).await?;
    note!(ui, "As partes de {} foram trocadas.", game.title);
    Ok(())
}

async fn fetch_gog(accounts: &Accounts, game: &GameEntry) -> Result<Release> {
    let account = game
        .owners
        .first()
        .context(tr!("nenhuma conta possui este jogo"))?;
    let accounts = accounts.gog();
    // Se a consulta falhar, a lista sairia sem os complementos e eles seriam apagados.
    let owned = accounts.owned(account).await?;
    let bytes = gog::release::fetch(
        &http_client()?,
        gog::build::CONTENT_URL,
        gog::build::CDN_URL,
        &owned,
        game.catalog_item_id.parse()?,
    )
    .await?;
    Ok(Release {
        manifest: Manifest::parse(&bytes)?,
        download: ManifestDownload {
            bytes,
            servers: Vec::new(),
            parts: Parts::default(),
        },
        links: Some(Links {
            accounts,
            account: account.clone(),
            product: game.catalog_item_id.clone(),
            content: gog::build::CONTENT_URL.into(),
        }),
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
    let games = library_for(ui, accounts, &[query]).await?;
    let game = library::find_game(&games, query)?.clone();
    let release = match is_itch(&game.app_name) {
        true => None,
        false => Some(fetch_release(accounts, &game).await?),
    };
    let manifest = release
        .as_ref()
        .map(|release| release.manifest.clone())
        .unwrap_or_default();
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
    // Um download interrompido continua com as partes que já tinha.
    let tags = match (&release, known) {
        (None, _) => None,
        (_, Some(_)) => files::chosen_tags(&record.place(&game.app_name)?)?,
        (Some(release), None) => choose_parts(ui, &game.title, release, None, true).await?,
    };
    note!(ui, "{} → {}", game.title, record.path.display());
    if let Some(release) = &release {
        let (download, installed) = release.sizes(tags.as_ref());
        note!(
            ui,
            "Download de {}; ocupa {}. Se parar no meio, repita o comando para continuar.",
            size(download),
            size(installed)
        );
    }
    Registry::update(&state, |registry| {
        registry.games.insert(game.app_name.clone(), record.clone());
        if let Some(dir) = games_dir {
            registry.games_dir = Some(dir);
        }
    })
    .await?;
    let options = Options {
        jobs: jobs.into(),
        tags,
        ..Options::default()
    };
    match &release {
        Some(release) => apply(ui, &game.app_name, &record, release, &options).await?,
        None => apply_itch(ui, accounts, &game, &record, options).await?,
    }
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

/// As conquistas de um jogo na loja dele, com a situação de uma conta.
pub async fn fetch_achievements(
    accounts: &Accounts,
    game: &GameEntry,
    account: &str,
) -> Result<Vec<Achievement>> {
    let http = http_client()?;
    if is_itch(&game.app_name) {
        return Ok(Vec::new());
    }
    if gog::is_gog(&game.app_name) {
        let token = accounts.gog().access_token(account).await?;
        let base = gog::achievements::BASE_URL;
        return gog::achievements::fetch(&http, base, &token, account, &game.catalog_item_id).await;
    }
    let token = accounts.access_token(account).await?.access_token;
    let base = &achievements_base();
    achievements::fetch(&http, base, &token, account, &game.namespace).await
}

/// Endereço da loja, trocável nos testes.
pub fn achievements_base() -> String {
    #[cfg(debug_assertions)]
    if let Ok(base) = std::env::var("EPIC_RS_STORE") {
        return base;
    }
    achievements::BASE_URL.to_owned()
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
    let list = fetch_achievements(accounts, game, &account).await?;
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

/// O mesmo que [`apply`] para um jogo da itch.io.
async fn apply_itch(
    ui: &impl Ui,
    accounts: &Accounts,
    entry: &GameEntry,
    game: &Installed,
    options: Options,
) -> Result<()> {
    let record = itch::apply(ui, accounts, entry, game, options).await?;
    Registry::update(&config::state_dir()?, |registry| {
        registry.games.insert(entry.app_name.clone(), record);
    })
    .await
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
    let (http, place) = (http_client()?, game.place(app)?);
    let bytes = &release.download.bytes;
    let on_progress = |progress| ui.progress(progress);
    let result = match &release.links {
        Some(links) => {
            download::install(&http, links, manifest, bytes, &place, options, &on_progress).await
        }
        None => {
            let source = Source {
                http: &http,
                servers: &release.download.servers,
                addon_servers: &[],
                manifest,
                manifest_bytes: bytes,
            };
            files::install(source, &place, options, &on_progress).await
        }
    };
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

/// O manifest só com as partes instaladas.
fn installed_parts(game: &Installed, app: &str, bytes: &[u8]) -> Result<Manifest> {
    let mut manifest = Manifest::parse(bytes)?;
    if let Some(tags) = files::chosen_tags(&game.place(app)?)? {
        manifest.keep(&tags);
    }
    Ok(manifest)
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
    let manifest = installed_parts(&game, &app, &bytes)?;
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
    let manifest = installed_parts(&game, &app, &bytes)?;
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
    let entry = library::find_game(&games, &app)?;
    let count = damaged.len();
    if is_itch(&app) {
        let options = Options {
            damaged,
            ..Options::default()
        };
        apply_itch(ui, accounts, entry, &game, options).await?;
        note!(ui, "{count} arquivo(s) de {} reparado(s).", game.title);
        return Ok(());
    }
    let current = fetch_release(accounts, entry).await?;
    let release = Release {
        manifest,
        download: ManifestDownload {
            bytes,
            servers: current.download.servers,
            parts: Parts::default(),
        },
        links: current.links,
    };
    let options = Options {
        damaged,
        tags: files::chosen_tags(&game.place(&app)?)?,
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
    let entry = library::find_game(library, app)?;
    if is_itch(app) {
        if !files::is_mixed(&place) && !itch::has_update(accounts, entry, &bytes).await? {
            note!(ui, "{} está em dia ({}).", game.title, game.version);
        } else if check {
            note!(ui, "{} tem uma versão nova.", game.title);
        } else {
            apply_itch(ui, accounts, entry, game, Options::default()).await?;
            note!(ui, "{} atualizado.", game.title);
        }
        return Ok(());
    }
    let release = fetch_release(accounts, entry).await?;
    let same = release.download.bytes == bytes;
    if same && !files::is_mixed(&place) {
        note!(ui, "{} está em dia ({}).", game.title, game.version);
        return Ok(());
    }
    // Uma atualização mantém as partes escolhidas.
    let tags = files::chosen_tags(&place)?;
    let mut wanted = release.manifest.clone();
    if let Some(tags) = &tags {
        wanted.keep(tags);
    }
    note!(
        ui,
        "{}: {} → {}, até {} para baixar.",
        game.title,
        game.version,
        release.manifest.build_version,
        size(files::update_size(
            &installed_parts(game, app, &bytes)?,
            &wanted
        ))
    );
    if check {
        return Ok(());
    }
    let options = Options {
        tags,
        ..Options::default()
    };
    apply(ui, app, game, &release, &options).await?;
    note!(ui, "{} atualizado.", game.title);
    Ok(())
}

/// A loja tem outra versão deste jogo, ou há uma troca por terminar?
pub async fn has_update(accounts: &Accounts, entry: &GameEntry, game: &Installed) -> Result<bool> {
    let place = game.place(&entry.app_name)?;
    let Some(bytes) = files::installed_manifest(&place)? else {
        return Ok(false);
    };
    if is_itch(&entry.app_name) {
        return Ok(files::is_mixed(&place) || itch::has_update(accounts, entry, &bytes).await?);
    }
    Ok(files::is_mixed(&place) || fetch_release(accounts, entry).await?.download.bytes != bytes)
}
