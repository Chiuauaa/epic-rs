//! Correções por jogo do umu: a base pública dele liga o código de cada loja ao do jogo.

use std::time::Duration;

use reqwest::Client;
use serde::Deserialize;
use tracing::debug;

pub const BASE_URL: &str = "https://umu.openwinecomponents.org/umu_api.php";
/// Sem resposta, o jogo abre sem as correções; não vale esperar mais.
const PATIENCE: Duration = Duration::from_secs(4);

/// Como o umu conhece um jogo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub game: String,
    /// Nome da loja para o umu.
    pub store: &'static str,
}

impl Default for Identity {
    fn default() -> Self {
        Self {
            game: "umu-default".into(),
            store: "none",
        }
    }
}

/// `store` é `egs` ou `gog`, e `code` o código do jogo nela.
pub async fn identify(http: &Client, base: &str, store: &'static str, code: &str) -> Identity {
    #[derive(Deserialize)]
    struct Known {
        umu_id: String,
    }
    let found = async {
        http.get(base)
            .query(&[("store", store), ("codename", code)])
            .timeout(PATIENCE)
            .send()
            .await?
            .error_for_status()?
            .json::<Vec<Known>>()
            .await
    };
    let game = match found.await {
        Ok(list) => list.into_iter().map(|known| known.umu_id).find(|id| {
            // Vira uma variável de ambiente e o nome de um arquivo de correção.
            id.strip_prefix("umu-").is_some_and(|rest| {
                !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_alphanumeric())
            })
        }),
        Err(error) => {
            debug!("não consultei as correções do umu: {error}");
            None
        }
    };
    Identity {
        game: game.unwrap_or_else(|| Identity::default().game),
        store,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::query_param};

    #[tokio::test]
    async fn finds_the_game_or_uses_the_default() {
        let server = MockServer::start().await;
        for (code, body) in [
            ("Ginger", r#"[{"title":"Um jogo","umu_id":"umu-1091500"}]"#),
            ("Nada", "[]"),
            ("Ruim", r#"[{"umu_id":"umu-../../x"}]"#),
        ] {
            Mock::given(query_param("codename", code))
                .and(query_param("store", "egs"))
                .respond_with(ResponseTemplate::new(200).set_body_string(body))
                .mount(&server)
                .await;
        }
        let http = Client::new();
        for (code, expected) in [
            ("Ginger", "umu-1091500"),
            ("Nada", "umu-default"),
            ("Ruim", "umu-default"),
            ("Erro", "umu-default"),
        ] {
            let found = identify(&http, &server.uri(), "egs", code).await;
            assert_eq!(
                (found.game.as_str(), found.store),
                (expected, "egs"),
                "{code}"
            );
        }
    }
}
