//! Comando `saves` e a sincronização ao abrir um jogo.

use crate::{
    accounts::Accounts,
    api::{
        catalog, http_client,
        saves::{self as api, CloudFiles},
    },
    config,
    installed::Registry,
    launch::{GameLock, Home},
    library,
    saves::{Owner, Saves, State, VERSION_FORMAT},
    ui::{Question, Ui},
};
use anyhow::{Context, Result, bail};
use chrono::{DateTime, Local, NaiveDateTime};
use reqwest::Client;

use super::{
    account_name,
    play::{choose_account, find_installed},
    sync_launcher,
};
use crate::i18n::{tr, translate};

pub enum Action {
    Compare,
    Download,
    Upload,
}

/// O que `show` descobriu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Situation {
    /// O jogo não guarda saves na nuvem.
    Unsupported,
    /// Nunca foi aberto com esta conta, então não há saves no PC.
    NeverOpened,
    Compared(State),
}

pub async fn show(
    ui: &impl Ui,
    accounts: &Accounts,
    query: &str,
    account: Option<String>,
    action: Action,
) -> Result<Situation> {
    let registry = Registry::load(&config::state_dir()?)?;
    let app = find_installed(&registry, query)?;
    let game = &registry.games[&app];
    sync_launcher(ui, accounts).await;
    let http = http_client()?;
    let (mut libraries, failures) = library::fetch_all(&http, accounts).await?;
    for (id, message) in &failures {
        warning!(ui, "{}: {message}", account_name(accounts, id));
    }
    libraries.retain(|library| library.items.iter().any(|item| item.app_name == app));
    if libraries.is_empty() {
        bail!(tr!("nenhuma conta conectada possui {}", game.title));
    }
    let wanted = match &account {
        Some(account) => Some(accounts.resolve(account)?),
        None => registry
            .choices
            .get(&app)
            .map(|choice| choice.account.clone()),
    };
    let owner = choose_account(ui, accounts, &libraries, wanted, account.is_some()).await?;
    let item = owner
        .items
        .iter()
        .find(|item| item.app_name == app)
        .context(tr!("o jogo sumiu da biblioteca"))?;
    let rules = catalog::fetch(
        &http,
        &owner.access_token,
        catalog::BASE_URL,
        &[&item.catalog_item_id],
    )
    .await?
    .remove(&item.catalog_item_id)
    .context(tr!("a Epic não informou os dados do jogo"))?
    .save_rules();
    let Some(rules) = rules else {
        note!(ui, "{} não oferece saves na nuvem.", game.title);
        return Ok(Situation::Unsupported);
    };
    let files = api::list(
        &http,
        &owner.access_token,
        api::BASE_URL,
        &owner.account,
        &app,
    )
    .await?;
    let home = Home::find(game, &app, &owner.account, &config::data_dir()?)?;
    note!(
        ui,
        "{}, conta {}",
        game.title,
        account_name(accounts, &owner.account)
    );
    note!(
        ui,
        "Nuvem: {}",
        match files.versions().as_slice() {
            [] => translate("vazia").to_owned(),
            versions => versions
                .iter()
                .map(|version| version_date(version))
                .collect::<Vec<_>>()
                .join(", "),
        }
    );
    if !home.is_ready() {
        note!(
            ui,
            "O jogo ainda não foi aberto com esta conta; os saves são baixados ao abrir."
        );
        return Ok(Situation::NeverOpened);
    }
    let saves = Saves::new(rules, &home.path(), &game.path, &owner.account)?;
    note!(ui, "No PC: {}", saves.folder().display());
    let busy = translate("com os saves sendo sincronizados");
    match action {
        Action::Compare => {}
        Action::Download => {
            let _lock = GameLock::acquire(game, &app, busy)?;
            fetch(ui, &http, &saves, &files).await?;
            return Ok(Situation::Compared(State::UpToDate));
        }
        Action::Upload => {
            let _lock = GameLock::acquire(game, &app, busy)?;
            let version = saves
                .upload(
                    &http,
                    &Owner {
                        access_token: &owner.access_token,
                        base: api::BASE_URL,
                        namespace: &item.namespace,
                        catalog_item_id: &item.catalog_item_id,
                        app_name: &app,
                        account_id: &owner.account,
                    },
                )
                .await?;
            note!(ui, "Saves enviados e conferidos: versão {version}.");
            return Ok(Situation::Compared(State::UpToDate));
        }
    }
    let state = saves.compare(&http, &files).await?;
    note!(
        ui,
        "{}",
        match state {
            State::NoCloud => translate("Nada para baixar."),
            State::UpToDate => translate("O PC e a nuvem estão iguais."),
            State::CloudNewer => translate("A nuvem está mais nova; será baixada ao abrir o jogo."),
            State::LocalNewer => translate(
                "O PC está mais novo; será enviado ao fechar o jogo, ou agora com --upload."
            ),
            State::Conflict => {
                translate(
                    "Os saves do PC e da nuvem são diferentes. Para ficar com os da nuvem, use --download \
             (os do PC vão para uma cópia); para ficar com os do PC, --upload.",
                )
            }
        }
    );
    Ok(Situation::Compared(state))
}

/// Ao abrir o jogo: baixa se não houver risco e pergunta se os dois lados
/// mudaram. Devolve falso se a pessoa desistiu de abrir.
pub async fn before_launch(
    ui: &impl Ui,
    http: &Client,
    saves: &Saves,
    owner: &Owner<'_>,
) -> Result<bool> {
    let files = list(http, owner).await?;
    match saves.compare(http, &files).await? {
        State::CloudNewer => fetch(ui, http, saves, &files).await?,
        State::Conflict => return solve_conflict(ui, http, saves, &files, owner).await,
        State::NoCloud | State::UpToDate | State::LocalNewer => {}
    }
    Ok(true)
}

async fn solve_conflict(
    ui: &impl Ui,
    http: &Client,
    saves: &Saves,
    files: &CloudFiles,
    owner: &Owner<'_>,
) -> Result<bool> {
    let local = saves.modified()?.map_or_else(
        || translate("sem data").to_owned(),
        |time| {
            DateTime::<Local>::from(time)
                .format(crate::i18n::date_time())
                .to_string()
        },
    );
    let mut options = vec![tr!("Usar os deste PC ({local})")];
    if let Some(version) = files.versions().last() {
        options.push(tr!("Usar os da nuvem ({})", version_date(version)));
    }
    options.push(translate("Cancelar").to_owned());
    let cancel = options.len() - 1;
    let question = Question {
        title: translate("Os saves deste PC e da nuvem são diferentes. Quais você quer usar?")
            .into(),
        options,
        suggested: 0,
        can_assume: false,
    };
    let Ok(choice) = ui.choose(question).await else {
        ui.warn(translate(
            "Os saves do PC e da nuvem são diferentes; mantive os do PC.",
        ));
        return Ok(true);
    };
    if choice == cancel {
        return Ok(false);
    }
    if choice == 0 {
        // Os da nuvem continuam lá como versão anterior.
        saves.upload(http, owner).await?;
        ui.note(translate("Saves deste PC enviados para a nuvem."));
    } else {
        fetch(ui, http, saves, files).await?;
    }
    Ok(true)
}

/// Data de uma versão da nuvem, no horário daqui.
fn version_date(version: &str) -> String {
    NaiveDateTime::parse_from_str(version, VERSION_FORMAT).map_or_else(
        |_| version.to_owned(),
        |date| {
            let local: DateTime<Local> = date.and_utc().into();
            local.format(crate::i18n::date_time()).to_string()
        },
    )
}

async fn list(http: &Client, owner: &Owner<'_>) -> Result<CloudFiles> {
    api::list(
        http,
        owner.access_token,
        owner.base,
        owner.account_id,
        owner.app_name,
    )
    .await
}

/// Depois que o jogo fecha: envia o progresso novo, se não houver dúvida.
pub async fn after_launch(
    ui: &impl Ui,
    http: &Client,
    saves: &Saves,
    owner: &Owner<'_>,
) -> Result<()> {
    let files = list(http, owner).await?;
    match saves.compare(http, &files).await? {
        State::LocalNewer => {
            saves.upload(http, owner).await?;
            note!(ui, "Saves enviados para a nuvem e conferidos.");
        }
        State::Conflict => note!(
            ui,
            "Não enviei os saves: os do PC e os da nuvem são diferentes. Veja `epic-rs saves`."
        ),
        State::NoCloud | State::UpToDate | State::CloudNewer => {}
    }
    Ok(())
}

async fn fetch(ui: &impl Ui, http: &Client, saves: &Saves, files: &CloudFiles) -> Result<()> {
    let backup = saves.download(http, files).await?;
    note!(ui, "Saves da nuvem baixados e conferidos.");
    if let Some(backup) = backup {
        note!(ui, "Cópia dos anteriores: {}", backup.display());
    }
    Ok(())
}
