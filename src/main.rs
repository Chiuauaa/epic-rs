mod cli;
mod terminal;

use std::io::{IsTerminal, Read};

use anyhow::{Context, Result, bail};
use chrono::Local;
use clap::{CommandFactory, FromArgMatches};
use cli::{AccountCommand, Cli, Command};
use epic_rs::i18n::{self, tr, translate};
use epic_rs::{
    accounts::{Accounts, Adopted, Removal, parse_code},
    actions::{
        cloud::{self, Action},
        detect, games, play, sync_launcher,
    },
    api::account::{AccountClient, Token},
    config,
    download::limit::SPEED,
    library,
    preferences::Preferences,
    ui::size,
};
use terminal::Terminal;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<()> {
    let preferences = Preferences::load(&config::config_dir()?);
    match &preferences {
        Ok(preferences) => preferences.apply_language(),
        Err(_) => Preferences::default().apply_language(),
    }
    let matches = cli::translated(Cli::command()).get_matches();
    let cli = Cli::from_arg_matches(&matches)?;
    let level = if cli.verbose { "debug" } else { "warn" };
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::new(format!("off,epic_rs={level}")))
        .with_writer(std::io::stderr)
        .init();

    let config_dir = config::config_dir()?;
    let accounts = Accounts::new(AccountClient::for_epic(&config_dir)?, config_dir);
    SPEED.set(preferences?.speed_limit);
    let ui = Terminal::default();
    match cli.command {
        Command::Account(command) => match command {
            AccountCommand::Add { no_browser } => add(&accounts, no_browser).await,
            AccountCommand::Import => import(&accounts).await,
            AccountCommand::List { refresh } => list_accounts(&accounts, refresh).await,
            AccountCommand::Default { account } => {
                let id = accounts.resolve(&account)?;
                accounts.set_default(&id).await?;
                println!("{}", tr!("Conta padrão: {account}."));
                Ok(())
            }
            AccountCommand::Remove { account } => remove(&accounts, &account).await,
        },
        Command::List => list_games(&accounts).await,
        Command::Install { game, dir, jobs } => {
            games::install(&ui, &accounts, &game, dir, jobs).await
        }
        Command::Launch {
            game,
            account,
            proton,
            choose,
        } => play::launch(&ui, &accounts, &game, account, proton, choose).await,
        Command::Saves {
            game,
            account,
            download,
            upload,
        } => {
            let action = match (download, upload) {
                (true, _) => Action::Download,
                (_, true) => Action::Upload,
                _ => Action::Compare,
            };
            cloud::show(&ui, &accounts, &game, account, action)
                .await
                .map(|_| ())
        }
        Command::Detect { folder } => {
            let places = folder.map_or(detect::Places::Everywhere, detect::Places::Folder);
            let result =
                library::sync_all(&accounts, &library::load_cached(&config::cache_dir()?)).await?;
            library::save_cached(&config::cache_dir()?, &result.games)?;
            let found = detect::run(&ui, &result.games, places).await?;
            if found.is_empty() {
                println!("{}", tr!("Nenhum jogo novo encontrado."));
            }
            for title in found {
                println!("{}", tr!("Encontrado: {title}"));
            }
            Ok(())
        }
        Command::Verify { game } => games::verify(&ui, &game),
        Command::Repair { game } => games::repair(&ui, &accounts, &game).await,
        Command::Update { game, check } => {
            games::update(&ui, &accounts, game.as_deref(), check).await
        }
        Command::Parts { game } => games::change_parts(&ui, &accounts, &game).await,
        Command::Components { game } => play::components(&ui, &game).await,
        Command::Achievements { game, account } => {
            games::achievements(&ui, &accounts, &game, account).await
        }
        Command::Uninstall { game, saves } => games::uninstall(&ui, &game, saves).await,
        Command::Cancel { game } => games::cancel(&ui, &game).await,
        Command::Manifest { game, files } => show_manifest(&accounts, &game, files).await,
    }
}

async fn add(accounts: &Accounts, no_browser: bool) -> Result<()> {
    let url = accounts.login_url()?.to_string();
    let has_accounts = !accounts.ids()?.is_empty();
    println!("{}", tr!("1. Entre na conta neste endereço:\n\n   {url}\n"));
    if has_accounts {
        println!(
            "{}",
            tr!("   Para conectar OUTRA conta, abra-o numa janela anônima.\n")
        );
    } else if !no_browser && !open_browser(&url) {
        println!(
            "{}",
            tr!("   (Não consegui abrir o navegador; abra o endereço à mão.)\n")
        );
    }
    println!(
        "{}",
        tr!("2. No fim aparece um texto com \"authorizationCode\". Copie só o valor dele.\n")
    );

    let added = accounts.add(&read_code()?).await?;
    let name = added.token.name();
    if added.is_new {
        println!("{}", tr!("Conta {name} conectada."));
    } else {
        println!(
            "{}",
            tr!("A conta {name} já estava conectada; a sessão dela foi renovada.")
        );
        println!(
            "{}",
            tr!("Se você queria outra conta, repita numa janela anônima.")
        );
    }
    Ok(())
}

async fn import(accounts: &Accounts) -> Result<()> {
    let token = epic_rs::egl_import::import_from_egl()
        .await
        .context(tr!("não consegui importar a conta do launcher oficial"))?;
    let name = token.name();
    accounts.unignore(&token.account_id).await?;
    match accounts.adopt(&token).await? {
        Adopted::New => println!("{}", tr!("Conta {name} importada do launcher oficial.")),
        Adopted::Updated => println!(
            "{}",
            tr!("A conta {name} já estava conectada; o token foi atualizado.")
        ),
        Adopted::Unchanged => println!("{}", tr!("A conta {name} já estava conectada e em dia.")),
    }
    Ok(())
}

async fn list_accounts(accounts: &Accounts, refresh: bool) -> Result<()> {
    sync_launcher(&Terminal::default(), accounts).await;
    let ids = accounts.ids()?;
    if ids.is_empty() {
        println!(
            "{}",
            tr!("Nenhuma conta conectada; rode `epic-rs account add` ou `epic-rs account import`.")
        );
        return Ok(());
    }
    let default = accounts.default_id()?;
    let checks: Vec<_> = ids
        .iter()
        .map(|id| tokio::spawn(check(accounts.clone(), id.clone(), refresh)))
        .collect();
    let mut failures = 0;
    for (id, check) in ids.iter().zip(checks) {
        let mark = if default.as_ref() == Some(id) {
            "*"
        } else {
            " "
        };
        let name = accounts
            .load(id)
            .map_or_else(|_| "?".to_owned(), |token| token.name().to_owned());
        println!("{mark} {name}  ({id})");
        match check.await? {
            Ok(token) => println!(
                "{}",
                tr!(
                    "    conectada; token até {}, renovável até {}",
                    local(token.expires_at),
                    local(token.refresh_expires_at)
                )
            ),
            Err(error) => {
                failures += 1;
                println!("{}", tr!("    problema: {error:#}"));
            }
        }
    }
    println!("{}", tr!("\n* conta padrão"));
    if failures > 0 {
        bail!(tr!("{failures} conta(s) com problema"));
    }
    Ok(())
}

async fn check(accounts: Accounts, id: String, refresh: bool) -> Result<Token> {
    let token = if refresh {
        accounts.force_refresh(&id).await?
    } else {
        accounts.access_token(&id).await?
    };
    accounts.verify(&token).await?;
    Ok(token)
}

fn local(time: chrono::DateTime<chrono::Utc>) -> impl std::fmt::Display {
    time.with_timezone(&Local).format(i18n::date_time())
}

async fn list_games(accounts: &Accounts) -> Result<()> {
    sync_launcher(&Terminal::default(), accounts).await;
    let ids = accounts.ids()?;
    if ids.is_empty() {
        println!(
            "{}",
            tr!("Nenhuma conta conectada; rode `epic-rs account add` ou `epic-rs account import`.")
        );
        return Ok(());
    }
    // Mapa de id → nome para exibição
    let mut names: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for id in &ids {
        let name = accounts
            .load(id)
            .map(|t| t.name().to_owned())
            .unwrap_or_else(|_| id.clone());
        names.insert(id.clone(), name);
    }

    println!("{}", tr!("Buscando jogos...\n"));
    let result = library::sync_all(accounts, &library::load_cached(&config::cache_dir()?)).await?;

    for (_, msg) in &result.failures {
        eprintln!("⚠ {msg}");
    }

    if result.games.is_empty() {
        println!("{}", tr!("Nenhum jogo na biblioteca."));
        return Ok(());
    }

    // Largura máxima do título
    let max_title = result
        .games
        .iter()
        .map(|g| g.title.chars().count())
        .max()
        .unwrap_or(10)
        .min(55);

    println!(
        "{:<width$}  {}",
        translate("JOGO"),
        translate("CONTAS"),
        width = max_title
    );
    println!("{}", "-".repeat(max_title + 30));

    for game in &result.games {
        let title = if game.title.chars().count() > max_title {
            let short: String = game.title.chars().take(max_title - 1).collect();
            format!("{short}…")
        } else {
            game.title.clone()
        };
        let owner_names: Vec<&str> = game
            .owners
            .iter()
            .filter_map(|id| names.get(id).map(String::as_str))
            .collect();
        println!(
            "{:<width$}  {}",
            title,
            owner_names.join(", "),
            width = max_title
        );
    }

    println!(
        "{}",
        tr!("\n{} jogos. Contas: {}.", result.games.len(), ids.len())
    );
    Ok(())
}

async fn show_manifest(accounts: &Accounts, query: &str, files: bool) -> Result<()> {
    let (game, release) = games::select(&Terminal::default(), accounts, query).await?;
    let manifest = release.manifest;
    println!("{}  ({})", game.title, game.app_name);
    println!("{}", tr!("Versão:      {}", manifest.build_version));
    if !manifest.launch_exe.is_empty() {
        println!("{}", tr!("Executável:  {}", manifest.launch_exe));
    }
    println!("{}", tr!("Download:    {}", size(manifest.download_size())));
    println!("{}", tr!("Instalado:   {}", size(manifest.install_size())));
    println!("{}", tr!("Arquivos:    {}", manifest.files.len()));
    if files {
        println!();
        for file in &manifest.files {
            println!("{:>10}  {}", size(file.size()), file.path);
        }
    }
    Ok(())
}

async fn remove(accounts: &Accounts, account: &str) -> Result<()> {
    let id = accounts.resolve(account)?;
    match accounts.remove(&id).await? {
        Removal::Done => println!("{}", tr!("Sessão encerrada e token apagado.")),
        Removal::LocalOnly => {
            println!(
                "{}",
                tr!("Token apagado deste computador, mas a Epic não confirmou o fim da sessão.")
            )
        }
    }
    if accounts.default_id()?.is_none() && !accounts.ids()?.is_empty() {
        println!(
            "{}",
            tr!("Você ficou sem conta padrão; escolha uma com `epic-rs account default`.")
        );
    }
    Ok(())
}

fn read_code() -> Result<String> {
    let mut input = String::new();
    if std::io::stdin().is_terminal() {
        input = rpassword::prompt_password(translate(
            "Cole o código aqui (ele não aparece) e tecle Enter: ",
        ))
        .context(tr!("não consegui ler o código"))?;
    } else {
        std::io::stdin()
            .read_to_string(&mut input)
            .context(tr!("não consegui ler o código"))?;
    }
    parse_code(&input)
}

fn open_browser(url: &str) -> bool {
    epic_rs::sys::open(url.as_ref()).is_ok()
}
