//! itch.io: conta, biblioteca e pacotes dos jogos, pela API pública dela.

pub mod accounts;
pub mod api;
pub mod package;

/// Começo do código de contas e jogos da itch.io, que os separa dos das outras lojas.
pub const PREFIX: &str = "itch-";

/// Onde a pessoa cria a chave que dá ao programa.
pub const KEYS_URL: &str = "https://itch.io/user/settings/api-keys";

pub fn is_itch(id: &str) -> bool {
    id.starts_with(PREFIX)
}
