//! Jogos da itch.io, que vêm num pacote inteiro: baixa, abre e entrega ao instalador.

use anyhow::{Context, Result, bail, ensure};

use super::account_name;
use crate::i18n::{tr, translate};
use crate::{
    accounts::Accounts,
    api::http_client,
    download::install::{self as files, Options},
    installed::Installed,
    itch::{
        PREFIX,
        api::{self, Game, Upload},
        package::{self, Item},
    },
    launch::GameLock,
    library::GameEntry,
    manifest::{
        Manifest,
        package::{About, about, build},
    },
    ui::{Question, Ui, size},
};

/// Uma compra que libera o download, e a chave da conta que a fez.
struct Access {
    key: String,
    base: String,
    game: Game,
}

async fn access(accounts: &Accounts, entry: &GameEntry) -> Result<Access> {
    let shop = accounts.itch();
    let number = entry.catalog_item_id.parse()?;
    let mut last_error = None;
    for id in entry.owners.iter().filter(|id| id.starts_with(PREFIX)) {
        match shop.purchase(id, number).await {
            Ok(Some(game)) => {
                return Ok(Access {
                    key: shop.key(id)?,
                    base: shop.base().to_owned(),
                    game,
                });
            }
            Ok(None) => {}
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| anyhow::anyhow!(tr!("nenhuma conta possui este jogo"))))
}

/// Pacotes que servem para este computador, com o melhor palpite primeiro.
async fn offers(access: &Access) -> Result<Vec<Upload>> {
    let all = api::uploads(&http_client()?, &access.base, &access.key, &access.game).await?;
    let found = all.len();
    let mut offers: Vec<Upload> = all
        .into_iter()
        .filter(|upload| upload.systems.windows || (cfg!(unix) && upload.systems.linux))
        .collect();
    let outside = offers.iter().filter(|upload| upload.external).count();
    offers.retain(|upload| !upload.external);
    if offers.is_empty() && outside > 0 {
        bail!(tr!(
            "este jogo é baixado de outro site, que o epic-rs não conhece; baixe pela página dele"
        ));
    }
    ensure!(
        !offers.is_empty(),
        tr!("a itch.io não tem um download deste jogo para este sistema ({found} arquivos)")
    );
    offers.sort_by_key(|upload| (upload.demo, cfg!(unix) && !upload.systems.linux));
    Ok(offers)
}

/// Tamanho do download do pacote que seria sugerido.
pub async fn download_size(accounts: &Accounts, entry: &GameEntry) -> Result<u64> {
    let offers = offers(&access(accounts, entry).await?).await?;
    Ok(offers.first().map_or(0, |upload| upload.size))
}

/// O pacote pedido antes, se ainda existir, ou o que a pessoa escolher.
async fn choose_upload(
    ui: &impl Ui,
    title: &str,
    mut offers: Vec<Upload>,
    before: Option<u64>,
) -> Result<Upload> {
    if let Some(index) = offers.iter().position(|upload| Some(upload.id) == before) {
        return Ok(offers.swap_remove(index));
    }
    let chosen = if offers.len() == 1 {
        0
    } else {
        let options = offers.iter().map(|upload| {
            let system = match (upload.systems.linux, upload.systems.windows) {
                (true, true) => "Linux, Windows",
                (true, false) => "Linux",
                _ => "Windows",
            };
            let text = format!("{} · {system} · {}", upload.name, size(upload.size));
            match upload.demo {
                true => format!("{text} · {}", translate("demonstração")),
                false => text,
            }
        });
        ui.choose(Question {
            title: tr!("Qual arquivo de {title} baixar?"),
            options: options.collect(),
            suggested: 0,
            can_assume: true,
        })
        .await?
    };
    ensure!(chosen < offers.len(), tr!("escolha inválida"));
    Ok(offers.swap_remove(chosen))
}

async fn choose_program(
    ui: &impl Ui,
    title: &str,
    items: &[Item],
    before: Option<&str>,
) -> Result<String> {
    let found = package::programs(items, cfg!(unix));
    if let Some(same) = found.iter().find(|item| Some(item.path.as_str()) == before) {
        return Ok(same.path.clone());
    }
    let chosen = match found.len() {
        0 => bail!(tr!("não achei no pacote um programa que este sistema abra")),
        1 => 0,
        _ => {
            ui.choose(Question {
                title: tr!("Qual destes abre {title}?"),
                options: found.iter().map(|item| item.path.clone()).collect(),
                suggested: 0,
                can_assume: true,
            })
            .await?
        }
    };
    let item = found.get(chosen).context(tr!("escolha inválida"))?;
    Ok(item.path.clone())
}

/// Deixa o jogo na versão atual da itch.io: instala, atualiza ou repara. Devolve
/// como ele ficou.
pub async fn apply(
    ui: &impl Ui,
    accounts: &Accounts,
    entry: &GameEntry,
    game: &Installed,
    mut options: Options,
) -> Result<Installed> {
    let app = entry.app_name.as_str();
    let place = game.place(app)?;
    let before = files::installed_manifest(&place)?
        .map(|bytes| about(&bytes))
        .transpose()?;
    let access = access(accounts, entry).await?;
    let offers = offers(&access).await?;

    let _lock = GameLock::acquire(game, app, translate("sendo instalado ou atualizado"))?;
    let control = tokio::task::block_in_place(|| place.prepare())?;
    let known = package::started(control).or(before.as_ref().map(|before| before.upload));
    let upload = choose_upload(ui, &game.title, offers, known).await?;
    if !options.damaged.is_empty()
        && before
            .as_ref()
            .is_none_or(|before| before.upload != upload.id || before.revision != upload.revision)
    {
        // O pacote da versão instalada não existe mais.
        bail!(tr!(
            "a itch.io já tem outra versão de {}; atualize para reparar",
            game.title
        ));
    }
    note!(
        ui,
        "{}: baixando {} ({}).",
        game.title,
        upload.name,
        size(upload.size)
    );
    let result = package::download(
        &http_client()?,
        &api::download_url(&access.base, &upload, &access.game),
        &access.key,
        &upload,
        control,
        &|progress| ui.progress(progress),
    )
    .await;
    ui.progress_end();
    result?;

    note!(ui, "Abrindo o pacote...");
    let items = tokio::task::block_in_place(|| package::open(control, &upload.name))?;
    let before_exe = before.as_ref().map(|before| before.launch_exe.as_str());
    let launch_exe = choose_program(ui, &game.title, &items, before_exe).await?;
    let list: Vec<(String, bool)> = items
        .into_iter()
        .map(|item| {
            let program = item.is_program() || item.path == launch_exe;
            (item.path, program)
        })
        .collect();
    let bytes = tokio::task::block_in_place(|| {
        build(
            &control.join(files::STAGED),
            About {
                upload: upload.id,
                revision: upload.revision.clone(),
                version: upload.version.clone(),
                launch_exe,
            },
            &list,
        )
    })?;
    let manifest = Manifest::parse(&bytes)?;
    options.tags = None;
    let result = files::install(
        files::Source {
            http: &http_client()?,
            servers: &[],
            addon_servers: &[],
            manifest: &manifest,
            manifest_bytes: &bytes,
        },
        &place,
        &options,
        &|progress| ui.progress(progress),
    )
    .await;
    ui.progress_end();
    result?;
    tokio::task::block_in_place(|| package::clear(control))?;
    Ok(Installed {
        version: manifest.build_version,
        launch_exe: manifest.launch_exe,
        complete: true,
        ..game.clone()
    })
}

/// A itch.io tem outro conteúdo para o pacote instalado?
pub async fn has_update(accounts: &Accounts, entry: &GameEntry, installed: &[u8]) -> Result<bool> {
    let now = about(installed)?;
    let offers = offers(&access(accounts, entry).await?).await?;
    Ok(!offers
        .iter()
        .any(|upload| upload.id == now.upload && upload.revision == now.revision))
}

/// Contas que têm o jogo agora, e as que não responderam.
pub async fn owners(ui: &impl Ui, accounts: &Accounts, number: u64) -> Result<Vec<String>> {
    let shop = accounts.itch();
    let mut owners = Vec::new();
    for id in shop.ids()? {
        match shop.purchase(&id, number).await {
            Ok(Some(_)) => owners.push(id),
            Ok(None) => {}
            Err(error) => warning!(ui, "{}: {error:#}", account_name(accounts, &id)),
        }
    }
    Ok(owners)
}
