use std::path::PathBuf;

use clap::{Parser, Subcommand};
use epic_rs::i18n;

/// Cliente não oficial da Epic Games Store para Linux.
#[derive(Parser)]
#[command(version)]
pub struct Cli {
    /// Mostra detalhes do que está acontecendo
    #[arg(short, long, global = true)]
    pub verbose: bool,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub enum Command {
    /// Gerencia as contas da Epic
    #[command(subcommand)]
    Account(AccountCommand),
    /// Lista os jogos de todas as contas
    List,
    /// Instala um jogo, ou continua de onde parou
    Install {
        /// Nome do jogo, um trecho dele ou o código
        game: String,
        /// Pasta dos jogos; fica lembrada para os próximos
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Downloads simultâneos
        #[arg(long, default_value_t = 12, value_parser = clap::value_parser!(u8).range(1..=64))]
        jobs: u8,
    },
    /// Acha jogos da Epic que já estão no disco
    Detect {
        /// Procura só nesta pasta e nas conhecidas; sem nada, em todos os discos
        folder: Option<PathBuf>,
    },
    /// Abre um jogo instalado
    Launch {
        /// Nome do jogo, um trecho dele ou o código
        game: String,
        /// Nome ou id da conta
        #[arg(long)]
        account: Option<String>,
        /// Nome do Proton, um trecho dele ou a pasta
        #[arg(long)]
        proton: Option<String>,
        /// Pergunta de novo a conta e o Proton
        #[arg(long)]
        choose: bool,
    },
    /// Compara os saves do PC com os da nuvem da Epic
    Saves {
        /// Nome do jogo, um trecho dele ou o código
        game: String,
        /// Nome ou id da conta
        #[arg(long)]
        account: Option<String>,
        /// Troca os saves do PC pelos da nuvem, guardando uma cópia
        #[arg(long, conflicts_with = "upload")]
        download: bool,
        /// Envia os saves do PC como a versão mais nova; as antigas continuam na nuvem
        #[arg(long)]
        upload: bool,
    },
    /// Confere os arquivos de um jogo instalado, sem alterar nada
    Verify {
        /// Nome do jogo, um trecho dele ou o código
        game: String,
    },
    /// Confere e baixa de novo os arquivos que faltam ou mudaram
    Repair {
        /// Nome do jogo, um trecho dele ou o código
        game: String,
    },
    /// Atualiza um jogo, ou todos os instalados
    Update {
        /// Nome do jogo, um trecho dele ou o código; sem nada, atualiza todos
        game: Option<String>,
        /// Só mostra o que há para atualizar
        #[arg(long)]
        check: bool,
    },
    /// Escolhe quais partes opcionais de um jogo instalado ficam no disco
    Parts {
        /// Nome do jogo, um trecho dele ou o código
        game: String,
    },
    /// Instala os componentes do Windows que um jogo pede, como o Visual C++
    Components {
        /// Nome do jogo, um trecho dele ou o código
        game: String,
    },
    /// Mostra as conquistas de um jogo
    Achievements {
        /// Nome do jogo, um trecho dele ou o código
        game: String,
        /// Nome ou id da conta; sem isto, a padrão ou a primeira que tem o jogo
        #[arg(long)]
        account: Option<String>,
    },
    /// Apaga um jogo instalado; os saves ficam, a não ser com --saves
    Uninstall {
        /// Nome do jogo, um trecho dele ou o código
        game: String,
        /// Apaga também os saves e as configurações deste PC
        #[arg(long)]
        saves: bool,
    },
    /// Desiste de um download interrompido e apaga o que já foi baixado
    Cancel {
        /// Nome do jogo, um trecho dele ou o código
        game: String,
    },
    /// Mostra a versão, o tamanho e os arquivos de um jogo, sem instalar
    Manifest {
        /// Nome do jogo, um trecho dele ou o código
        game: String,
        /// Lista todos os arquivos
        #[arg(long)]
        files: bool,
    },
}

#[derive(Subcommand)]
pub enum AccountCommand {
    /// Conecta uma conta (ou reconecta uma que expirou)
    Add {
        /// Só mostra o endereço, sem abrir o navegador
        #[arg(long)]
        no_browser: bool,
    },
    /// Importa a conta do launcher oficial da Epic (EGL v2)
    Import,
    /// Mostra as contas e confirma se as sessões valem
    List {
        /// Renova os tokens agora, mesmo que ainda valham
        #[arg(long)]
        refresh: bool,
    },
    /// Define a conta padrão
    Default {
        /// Nome ou id da conta
        account: String,
    },
    /// Encerra a sessão e apaga o token de uma conta
    Remove {
        /// Nome ou id da conta
        account: String,
    },
}

/// A ajuda no idioma atual.
pub fn translated(command: clap::Command) -> clap::Command {
    let text = |text: Option<&clap::builder::StyledStr>| {
        text.map(|text| i18n::translate_any(&text.to_string()))
    };
    let about = text(command.get_about());
    let names: Vec<String> = command
        .get_subcommands()
        .map(|command| command.get_name().to_owned())
        .collect();
    let mut command = command.mut_args(|arg| match text(arg.get_help()) {
        Some(help) => arg.help(help),
        None => arg,
    });
    if let Some(about) = about {
        command = command.about(about);
    }
    for name in names {
        command = command.mut_subcommand(name, translated);
    }
    command
}
