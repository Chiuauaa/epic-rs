//! GOG: conta, biblioteca e versões dos jogos.

pub mod account;
pub mod accounts;
pub mod achievements;
pub mod build;
pub mod components;
pub mod download;
pub mod library;
pub mod release;

/// Começo do código de contas e jogos da GOG, que os separa dos da Epic.
pub const PREFIX: &str = "gog-";

pub fn is_gog(id: &str) -> bool {
    id.starts_with(PREFIX)
}
