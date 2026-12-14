//! O que a pessoa pode pedir. Cada ação fala por um [`Ui`], sem saber se é
//! terminal ou janela.

use crate::i18n::tr;

macro_rules! note {
    ($ui:expr, $($text:tt)*) => { $ui.note(&crate::i18n::tr!($($text)*)) };
}
macro_rules! warning {
    ($ui:expr, $($text:tt)*) => { $ui.warn(&crate::i18n::tr!($($text)*)) };
}

pub mod cloud;
pub mod detect;
pub mod games;
pub mod itch;
pub mod play;

use std::time::Duration;

use anyhow::Context;
use tracing::debug;

use crate::{
    accounts::{Accounts, Adopted},
    egl_import,
    ui::Ui,
};

/// Aproveita sozinho o login do launcher oficial. Ele é opcional: sem ele, ou
/// se algo falhar, as contas já conectadas continuam servindo.
pub async fn sync_launcher(ui: &impl Ui, accounts: &Accounts) {
    let result = async {
        // Um cofre de senhas que não responde não pode impedir de jogar.
        let wait = Duration::from_secs(5);
        let token = tokio::time::timeout(wait, egl_import::import_from_egl())
            .await
            .context(tr!("o cofre de senhas não respondeu"))??;
        let adopted = accounts.adopt(&token).await?;
        anyhow::Ok((token, adopted))
    };
    match result.await {
        Ok((token, Adopted::New)) => {
            note!(
                ui,
                "Conta {} conectada pelo launcher oficial.",
                token.name()
            );
        }
        Ok(_) => {}
        Err(error) => debug!("launcher oficial não aproveitado: {error:#}"),
    }
}

/// Nome da conta para mostrar.
pub fn account_name(accounts: &Accounts, id: &str) -> String {
    if crate::gog::is_gog(id) {
        let token = accounts.gog().load(id);
        return token
            .ok()
            .and_then(|token| token.name)
            .map_or_else(|| id.to_owned(), |name| format!("{name} (GOG)"));
    }
    if crate::itch::is_itch(id) {
        return accounts
            .itch()
            .name(id)
            .map_or_else(|_| id.to_owned(), |name| format!("{name} (itch.io)"));
    }
    accounts
        .load(id)
        .map_or_else(|_| id.to_owned(), |token| token.name().to_owned())
}
