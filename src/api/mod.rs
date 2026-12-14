//! Conversa HTTP com os serviços da Epic.
pub mod account;
pub mod achievements;
pub mod catalog;
mod graphql;
pub mod launcher;
pub mod library;
pub mod ownership;
pub mod playtime;
pub mod saves;
pub mod shop;
pub mod store;

use std::time::Duration;

/// Cliente HTTP com limites de espera: parado demais vira erro, mas um download
/// grande pode demorar o quanto precisar.
pub fn http_client() -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(concat!("epic-rs/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(30))
        .build()
}
