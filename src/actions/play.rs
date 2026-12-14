//! Comando `launch`: escolhe a conta e o Proton e abre o jogo.

use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    time::Instant,
};

use crate::{
    accounts::Accounts,
    api::{self, catalog, http_client, library::LibraryItem, ownership},
    config, detect,
    download::install,
    gog::{self, components},
    installed::{Choice, Installed, Registry},
    itch,
    launch::{
        self, Home, Prefix, Session,
        proton::{self, Proton},
    },
    library::{self, AccountLibrary, GameEntry},
    manifest::Manifest,
    saves::{Owner, Saves},
    ui::{Question, Ui},
};
use anyhow::{Context, Result, bail};
use chrono::Utc;

use super::{account_name, cloud, sync_launcher};
use reqwest::Client;

use crate::i18n::{tr, translate};

pub async fn launch(
    ui: &impl Ui,
    accounts: &Accounts,
    query: &str,
    account: Option<String>,
    proton: Option<String>,
    choose: bool,
) -> Result<()> {
    let state = config::state_dir()?;
    let registry = Registry::load(&state)?;
    let app = find_installed(&registry, query)?;
    let mut game = registry.games[&app].clone();
    let data = config::data_dir()?;
    if game.official
        && let Some(latest) = detect::official(&data).and_then(|mut o| o.games.remove(&app))
    {
        // Ele pode ter atualizado o jogo depois da última busca.
        let title = game.title;
        game = Installed { title, ..latest };
    }
    let game = &game;
    if game.addon_of.is_some() {
        bail!(tr!("{} é um complemento; abra o jogo dele", game.title));
    }
    if !game.complete {
        bail!(tr!(
            "a instalação de {} não terminou; repita `epic-rs install`",
            game.title
        ));
    }
    if install::is_mixed(&game.path) {
        bail!(tr!(
            "a atualização de {} parou no meio; rode `epic-rs update` para terminar",
            game.title
        ));
    }
    if gog::is_gog(&app) || itch::is_itch(&app) {
        return launch_plain(ui, accounts, &app, game, account, proton, choose).await;
    }
    let exe = launch::executable(game)?;
    let saved = registry.choices.get(&app).filter(|_| !choose);

    // A posse é confirmada agora com a Epic, não com dados guardados.
    sync_launcher(ui, accounts).await;
    let http = http_client()?;
    let (mut libraries, failures) = library::fetch_all(&http, accounts).await?;
    libraries.retain(|library| library.items.iter().any(|item| item.app_name == app));
    for (id, message) in &failures {
        warning!(ui, "{}: {message}", account_name(accounts, id));
    }
    if libraries.is_empty() {
        bail!(tr!("nenhuma conta conectada possui {}", game.title));
    }
    let wanted = match &account {
        Some(account) => Some(accounts.resolve(account)?),
        None => saved.map(|choice| choice.account.clone()),
    };
    let owner = choose_account(ui, accounts, &libraries, wanted, account.is_some()).await?;
    let item = owner
        .items
        .iter()
        .find(|item| item.app_name == app)
        .context(tr!("o jogo sumiu da biblioteca"))?;
    let home = Home::find(game, &app, &owner.account, &data)?;
    let current = home.proton().filter(|_| home.is_official() && !choose);
    let proton = match (proton, current) {
        (None, Some(current)) => current,
        (wanted, _) => {
            choose_proton(
                ui,
                wanted.as_deref(),
                saved.map(|choice| &choice.proton),
                registry.last_proton.as_ref(),
            )
            .await?
        }
    };
    Registry::update(&state, |registry| {
        registry.last_played.insert(app.clone(), Utc::now());
        registry.last_proton = Some(proton.path.clone());
        registry.choices.insert(
            app.clone(),
            Choice {
                account: owner.account.clone(),
                proton: proton.path.clone(),
            },
        );
    })
    .await?;

    let player = account_name(accounts, &owner.account);
    if cfg!(windows) {
        note!(ui, "Abrindo {} com a conta {player}.", game.title);
    } else {
        note!(
            ui,
            "Abrindo {} com a conta {player} e {}.",
            game.title,
            proton.name
        );
    }
    let details = catalog::fetch(
        &http,
        &owner.access_token,
        catalog::BASE_URL,
        &[&item.catalog_item_id],
    )
    .await?
    .remove(&item.catalog_item_id)
    .context(tr!("a Epic não informou os dados do jogo"))?;

    let prefix = open_prefix(game, &app, &player, home).await?;
    let logs = state.join("logs");
    fs::create_dir_all(&logs)?;
    let log = logs.join(format!("{app}.log"));
    let _ = fs::remove_file(&log);
    if !prefix.is_ready() {
        note!(
            ui,
            "Preparando o Proton para este jogo; só na primeira vez..."
        );
        prefix.prepare(&proton.path, &log).await?;
    }
    let saves = match details.save_rules() {
        Some(rules) => Saves::new(rules, &prefix.path(), &game.path, &owner.account).map(Some),
        None => Ok(None),
    };
    if let Ok(Some(saves)) = &saves
        && let Some(copy) = saves.activate()?
    {
        warning!(
            ui,
            "Havia saves que o epic-rs não sabe de que conta são; guardei em {}.",
            copy.display()
        );
    }
    let player_account = owner_of(&owner.account, item, &owner.access_token);
    let go = match &saves {
        Ok(Some(saves)) => cloud::before_launch(ui, &http, saves, &player_account).await,
        _ => Ok(true),
    };
    // Sem a nuvem ainda dá para jogar; os saves do PC não foram tocados.
    if let Some(error) = go.as_ref().err().or(saves.as_ref().err()) {
        warning!(ui, "Não sincronizei os saves: {error:#}");
    }
    if matches!(go, Ok(false)) {
        note!(ui, "Cancelado; nada foi alterado.");
        return Ok(());
    }
    let ownership_token = if details.needs_ownership_token() {
        let token = ownership::fetch_token(
            &http,
            &owner.access_token,
            ownership::BASE_URL,
            &owner.account,
            &item.namespace,
            &item.catalog_item_id,
        )
        .await?;
        Some(prefix.save_ownership_token(&token)?)
    } else {
        None
    };
    let code = accounts.exchange_code(&owner.account).await?;
    let args = launch::arguments(
        game,
        details.extra_command(),
        &Session {
            app_name: &app,
            namespace: &item.namespace,
            account_id: &owner.account,
            account_name: &player,
            exchange_code: &code,
            ownership_token: ownership_token.as_deref(),
        },
    )?;
    ui.playing(true);
    let start = Instant::now();
    let status = prefix
        .run(Some(&proton.path), &log, &exe, &args, None)
        .await;
    ui.playing(false);
    let saved = Registry::update(&state, |registry| {
        registry.last_played.insert(app.clone(), Utc::now());
        *registry.played.entry(app.clone()).or_default() += start.elapsed().as_secs();
    });
    // Os saves ainda precisam ser enviados, mesmo que isto falhe.
    if let Err(error) = saved.await {
        warning!(ui, "Não guardei o tempo de jogo: {error:#}");
    }
    if let Ok(Some(saves)) = &saves
        && let Err(error) = saves.settle()
    {
        warning!(ui, "Não anotei de quem são os saves: {error:#}");
    }
    let status = status?;
    note!(ui, "{} foi fechado.", game.title);
    if let Ok(Some(saves)) = &saves
        && let Err(error) = send_saves(ui, accounts, &http, saves, owner, item).await
    {
        warning!(ui, "Os saves ficaram só no PC: {error:#}");
    }
    if !status.success() {
        // Muitos jogos saem com códigos arbitrários mesmo fechando normalmente.
        note!(
            ui,
            "Ele devolveu um código de saída ({status}). Se fechou sozinho, veja {}",
            log.display()
        );
    }
    Ok(())
}

/// Reserva o jogo, já com as correções que o umu tem para ele.
async fn open_prefix(game: &Installed, app: &str, player: &str, home: Home) -> Result<Prefix> {
    #[cfg_attr(windows, expect(unused_mut, reason = "lá não há umu"))]
    let mut prefix = Prefix::open(game, app, player, home)?;
    #[cfg(unix)]
    if !itch::is_itch(app) {
        use crate::launch::umu;
        let (store, code) = match app.strip_prefix(gog::PREFIX) {
            Some(product) => ("gog", product),
            None => ("egs", app),
        };
        let found = umu::identify(&http_client()?, umu::BASE_URL, store, code).await;
        prefix.identify(found);
    }
    Ok(prefix)
}

/// Roda os instaladores de componentes do Windows que o jogo traz ou pede, no
/// ambiente da conta que o jogou por último.
pub async fn components(ui: &impl Ui, query: &str) -> Result<()> {
    let state = config::state_dir()?;
    let registry = Registry::load(&state)?;
    let app = find_installed(&registry, query)?;
    let game = &registry.games[&app];
    if game.official {
        bail!(tr!(
            "{} é cuidado pelo launcher oficial; use-o para isso",
            game.title
        ));
    }
    let bytes = install::installed_manifest(&game.place(&app)?)?
        .context(tr!("a instalação não terminou; repita `epic-rs install`"))?;
    let manifest = Manifest::parse(&bytes)?;
    if !manifest.has_components() {
        bail!(tr!("{} não pede nenhum componente", game.title));
    }
    let choice = registry.choices.get(&app).context(tr!(
        "abra o jogo uma vez antes, para o ambiente dele existir"
    ))?;

    let http = http_client()?;
    let mut installers = Vec::new();
    if !manifest.prereq_path.is_empty() {
        let name = match manifest.prereq_name.as_str() {
            "" => manifest.prereq_path.clone(),
            name => name.to_owned(),
        };
        let exe = launch::inside(&game.path, &manifest.prereq_path.replace('\\', "/"))?;
        installers.push((name, exe, manifest.prereq_args.clone()));
    }
    if !manifest.dependencies.is_empty() {
        let cache = config::cache_dir()?;
        let found =
            components::find(&http, gog::build::CONTENT_URL, &manifest.dependencies).await?;
        for component in found {
            let exe = components::download(
                &http,
                components::CDN_URL,
                &component,
                &cache,
                &|progress| ui.progress(progress),
            )
            .await;
            ui.progress_end();
            let name = match component.readable_name.as_str() {
                "" => component.id,
                name => name.to_owned(),
            };
            installers.push((name, exe?, component.executable.arguments));
        }
    }

    let home = Home::own(game, &app, &choice.account)?;
    let prefix = open_prefix(
        game,
        &app,
        translate("com componentes sendo instalados"),
        home,
    )
    .await?;
    let logs = state.join("logs");
    fs::create_dir_all(&logs)?;
    let log = logs.join(format!("{app}-componentes.log"));
    let _ = fs::remove_file(&log);
    if !prefix.is_ready() {
        prefix.prepare(&choice.proton, &log).await?;
    }
    let mut failures = 0;
    for (name, exe, arguments) in installers {
        note!(ui, "Instalando {name}...");
        let arguments = launch::split_command(&arguments)?
            .into_iter()
            .map(Into::into);
        let is_package = exe
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("msi"));
        let folder = exe.parent().map(Path::to_owned);
        let (exe, arguments): (PathBuf, Vec<OsString>) = if is_package {
            let start = ["/i".into(), exe.into_os_string()];
            (
                "msiexec".into(),
                start.into_iter().chain(arguments).collect(),
            )
        } else {
            (exe, arguments.collect())
        };
        let status = prefix
            .run(
                Some(&choice.proton),
                &log,
                &exe,
                &arguments,
                folder.as_deref(),
            )
            .await?;
        // 3010 pede para reiniciar; 1638 é porque já há um mais novo. No Linux só
        // chega o resto da divisão por 256.
        let fine = |code: i32| {
            [0, 3010, 1638].contains(&code)
                || cfg!(unix) && [3010 % 256, 1638 % 256].contains(&code)
        };
        if !status.code().is_some_and(fine) {
            failures += 1;
            warning!(
                ui,
                "{name} não foi instalado ({status}); veja {}",
                log.display()
            );
        }
    }
    if failures > 0 {
        bail!(tr!("{failures} componente(s) não foram instalados"));
    }
    note!(ui, "Os componentes de {} foram instalados.", game.title);
    Ok(())
}

/// O mesmo na GOG e na itch.io, cujos jogos não recebem nada da loja ao abrir.
async fn launch_plain(
    ui: &impl Ui,
    accounts: &Accounts,
    app: &str,
    game: &Installed,
    account: Option<String>,
    proton: Option<String>,
    choose: bool,
) -> Result<()> {
    let state = config::state_dir()?;
    let registry = Registry::load(&state)?;
    let saved = registry.choices.get(app).filter(|_| !choose);
    let start = match app.strip_prefix(gog::PREFIX) {
        Some(product) => gog::release::start(&game.path, product)?,
        None => gog::release::Start {
            exe: game.launch_exe.clone(),
            ..Default::default()
        },
    };
    let find = |path: &str| launch::inside(&game.path, &path.replace('\\', "/"));
    let exe = find(&start.exe)?;
    let folder = match start.folder.as_str() {
        "" => None,
        folder => Some(find(folder)?),
    };
    let args: Vec<_> = launch::split_command(&start.arguments)?
        .into_iter()
        .map(Into::into)
        .collect();

    let owners = match app.strip_prefix(itch::PREFIX) {
        Some(number) => super::itch::owners(ui, accounts, number.parse()?).await?,
        None => gog_owners(ui, accounts, app).await?,
    };
    let owners: Vec<AccountLibrary> = owners
        .into_iter()
        .map(|account| AccountLibrary {
            account,
            access_token: String::new(),
            items: Vec::new(),
        })
        .collect();
    if owners.is_empty() {
        bail!(tr!("nenhuma conta conectada possui {}", game.title));
    }
    let explicit = account.is_some();
    let wanted = account.or_else(|| saved.map(|choice| choice.account.clone()));
    let owner = choose_account(ui, accounts, &owners, wanted, explicit).await?;
    // Um jogo feito para este sistema não passa pelo Proton.
    let native = !launch::is_windows_program(&exe)?;
    let proton = if native {
        None
    } else {
        let proton = choose_proton(
            ui,
            proton.as_deref(),
            saved.map(|choice| &choice.proton),
            registry.last_proton.as_ref(),
        );
        Some(proton.await?.path)
    };
    Registry::update(&state, |registry| {
        registry.last_played.insert(app.to_owned(), Utc::now());
        if proton.is_some() {
            registry.last_proton.clone_from(&proton);
        }
        registry.choices.insert(
            app.to_owned(),
            Choice {
                account: owner.account.clone(),
                proton: proton.clone().unwrap_or_default(),
            },
        );
    })
    .await?;

    let player = account_name(accounts, &owner.account);
    note!(ui, "Abrindo {} com a conta {player}.", game.title);
    let home = Home::own(game, app, &owner.account)?;
    let prefix = open_prefix(game, app, &player, home).await?;
    let logs = state.join("logs");
    fs::create_dir_all(&logs)?;
    let log = logs.join(format!("{app}.log"));
    let _ = fs::remove_file(&log);
    if let Some(proton) = proton.as_ref().filter(|_| !prefix.is_ready()) {
        note!(
            ui,
            "Preparando o Proton para este jogo; só na primeira vez..."
        );
        prefix.prepare(proton, &log).await?;
    }
    ui.playing(true);
    let begin = Instant::now();
    let status = prefix
        .run(proton.as_deref(), &log, &exe, &args, folder.as_deref())
        .await;
    ui.playing(false);
    let saved = Registry::update(&state, |registry| {
        registry.last_played.insert(app.to_owned(), Utc::now());
        *registry.played.entry(app.to_owned()).or_default() += begin.elapsed().as_secs();
    });
    if let Err(error) = saved.await {
        warning!(ui, "Não guardei o tempo de jogo: {error:#}");
    }
    let status = status?;
    note!(ui, "{} foi fechado.", game.title);
    if !status.success() {
        note!(
            ui,
            "Ele devolveu um código de saída ({status}). Se fechou sozinho, veja {}",
            log.display()
        );
    }
    Ok(())
}

/// Contas da GOG que têm o jogo agora.
async fn gog_owners(ui: &impl Ui, accounts: &Accounts, app: &str) -> Result<Vec<String>> {
    let shop = accounts.gog();
    let mut owners = Vec::new();
    for id in shop.ids()? {
        match shop.library(&id).await {
            Ok(games)
                if games
                    .iter()
                    .any(|game| app == format!("{}{}", gog::PREFIX, game.id)) =>
            {
                owners.push(id);
            }
            Ok(_) => {}
            Err(error) => warning!(ui, "{}: {error:#}", account_name(accounts, &id)),
        }
    }
    Ok(owners)
}

async fn send_saves(
    ui: &impl Ui,
    accounts: &Accounts,
    http: &Client,
    saves: &Saves,
    owner: &AccountLibrary,
    item: &LibraryItem,
) -> Result<()> {
    // O token de antes do jogo pode ter vencido.
    let token = accounts.access_token(&owner.account).await?;
    cloud::after_launch(
        ui,
        http,
        saves,
        &owner_of(&owner.account, item, &token.access_token),
    )
    .await
}

fn owner_of<'a>(account: &'a str, item: &'a LibraryItem, access_token: &'a str) -> Owner<'a> {
    Owner {
        access_token,
        base: api::saves::BASE_URL,
        namespace: &item.namespace,
        catalog_item_id: &item.catalog_item_id,
        app_name: &item.app_name,
        account_id: account,
    }
}

pub fn find_installed(registry: &Registry, query: &str) -> Result<String> {
    let entries = |addons: bool| -> Vec<GameEntry> {
        registry
            .games
            .iter()
            .filter(|(_, game)| addons || game.addon_of.is_none())
            .map(|(app, game)| GameEntry {
                title: game.title.clone(),
                app_name: app.clone(),
                ..GameEntry::default()
            })
            .collect()
    };
    // O nome de um complemento costuma conter o do jogo, que tem preferência.
    library::find_game(&entries(false), query)
        .cloned()
        .or_else(|_| library::find_game(&entries(true), query).cloned())
        .map(|game| game.app_name)
        .context(tr!("o jogo precisa estar instalado pelo epic-rs"))
}

pub async fn choose_account<'a>(
    ui: &impl Ui,
    accounts: &Accounts,
    owners: &'a [AccountLibrary],
    wanted: Option<String>,
    explicit: bool,
) -> Result<&'a AccountLibrary> {
    if let Some(wanted) = &wanted {
        if let Some(owner) = owners.iter().find(|owner| owner.account == *wanted) {
            return Ok(owner);
        }
        // Trocar de conta em silêncio abriria o jogo com outros saves.
        let name = account_name(accounts, wanted);
        if explicit {
            bail!(tr!("a conta {name} não possui este jogo"));
        }
        warning!(
            ui,
            "A conta {name}, usada da última vez, não está disponível."
        );
    } else if let [only] = owners {
        return Ok(only);
    }
    let default = accounts.default_id()?;
    let suggested = owners
        .iter()
        .position(|owner| Some(&owner.account) == default.as_ref())
        .unwrap_or(0);
    let names: Vec<String> = owners
        .iter()
        .map(|owner| account_name(accounts, &owner.account))
        .collect();
    let question = Question {
        title: translate("Com qual conta?").into(),
        options: names,
        suggested,
        can_assume: false,
    };
    Ok(&owners[ui.choose(question).await?])
}

async fn choose_proton(
    ui: &impl Ui,
    wanted: Option<&str>,
    saved: Option<&PathBuf>,
    last: Option<&PathBuf>,
) -> Result<Proton> {
    let mut found = proton::find(&config::home()?);
    if cfg!(windows) {
        return Ok(found.swap_remove(0));
    }
    if let Some(wanted) = wanted {
        let path = PathBuf::from(wanted);
        if path.join("proton").is_file() {
            return Ok(Proton {
                name: wanted.to_owned(),
                path: path.canonicalize()?,
            });
        }
        let lower = wanted.to_lowercase();
        let exact = found.iter().position(|p| p.name.to_lowercase() == lower);
        let index = exact.or_else(|| {
            found
                .iter()
                .position(|p| p.name.to_lowercase().contains(&lower))
        });
        let names: Vec<&str> = found.iter().map(|p| p.name.as_str()).collect();
        let index =
            index.with_context(|| tr!("não achei esse Proton; há: {}", names.join(", ")))?;
        return Ok(found.swap_remove(index));
    }
    if found.is_empty() {
        bail!(tr!(
            "nenhum Proton instalado; instale um pela Steam ou o proton-ge-custom"
        ));
    }
    let position = |path: Option<&PathBuf>| found.iter().position(|p| Some(&p.path) == path);
    if let Some(index) = position(saved) {
        return Ok(found.swap_remove(index));
    }
    let suggested = position(last).unwrap_or(0);
    let question = Question {
        title: translate("Com qual Proton?").into(),
        options: found.iter().map(|p| p.name.clone()).collect(),
        suggested,
        can_assume: true,
    };
    let index = ui.choose(question).await?;
    Ok(found.swap_remove(index))
}
