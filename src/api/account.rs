//! Serviço de contas: troca códigos por tokens, renova e encerra sessões.

use std::{fmt, path::Path, time::Duration};

use chrono::{DateTime, Utc};
use reqwest::{Client, RequestBuilder, Response, Url};
use serde::{Deserialize, Serialize};

use crate::i18n::{tr, translate};

pub const BASE_URL: &str = "https://account-public-service-prod03.ol.epicgames.com";

#[derive(Clone, Deserialize)]
pub struct Credentials {
    client_id: String,
    client_secret: String,
}

impl Credentials {
    pub fn new(client_id: impl Into<String>, client_secret: impl Into<String>) -> Self {
        Self {
            client_id: client_id.into(),
            client_secret: client_secret.into(),
        }
    }

    fn load(config_dir: &Path) -> anyhow::Result<Option<Self>> {
        let Some(bytes) = crate::storage::read_private(&config_dir.join("oauth.json"))? else {
            return Ok(None);
        };
        let credentials: Self = serde_json::from_slice(&bytes).map_err(|_| {
            anyhow::anyhow!(tr!(
                "oauth.json inválido; confira client_id e client_secret"
            ))
        })?;
        anyhow::ensure!(
            !credentials.client_id.trim().is_empty()
                && !credentials.client_secret.trim().is_empty(),
            tr!("oauth.json inválido; confira client_id e client_secret")
        );
        Ok(Some(credentials))
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Token {
    pub access_token: String,
    pub expires_at: DateTime<Utc>,
    pub refresh_token: String,
    pub refresh_expires_at: DateTime<Utc>,
    pub account_id: String,
    #[serde(rename = "displayName", default)]
    pub display_name: Option<String>,
}

impl Token {
    /// Nome para mostrar ao usuário.
    pub fn name(&self) -> &str {
        self.display_name.as_deref().unwrap_or(&self.account_id)
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Token")
            .field("account_id", &self.account_id)
            .field("expires_at", &self.expires_at)
            .field("refresh_expires_at", &self.refresh_expires_at)
            .finish_non_exhaustive()
    }
}

/// Nenhuma variante carrega tokens, URLs ou o corpo da resposta.
#[derive(Debug, thiserror::Error)]
pub enum AccountError {
    #[error(
        "{}",
        translate("configure o cliente OAuth da Epic em oauth.json para conectar uma conta")
    )]
    MissingCredentials,
    #[error("{}", tr!("a Epic recusou o pedido (HTTP {status}, {code})"))]
    Rejected { status: u16, code: String },
    #[error("{}", translate("não consegui falar com a Epic"))]
    Network(#[source] reqwest::Error),
    #[error("{}", translate("a Epic respondeu num formato inesperado"))]
    Decode,
}

impl From<reqwest::Error> for AccountError {
    fn from(error: reqwest::Error) -> Self {
        // A URL de encerrar sessão contém o próprio token.
        Self::Network(error.without_url())
    }
}

#[derive(Deserialize)]
struct ErrorBody {
    #[serde(rename = "errorCode")]
    code: String,
}

#[derive(Clone)]
pub struct AccountClient {
    http: Client,
    base: String,
    credentials: Option<Credentials>,
}

impl AccountClient {
    pub fn for_epic(config_dir: &Path) -> anyhow::Result<Self> {
        Ok(Self::new(BASE_URL, Credentials::load(config_dir)?)?)
    }

    pub fn new(base: &str, credentials: Option<Credentials>) -> Result<Self, AccountError> {
        let http = Client::builder()
            .user_agent(concat!("epic-rs/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self {
            http,
            base: base.trim_end_matches('/').to_owned(),
            credentials,
        })
    }

    /// Página que pede o login e termina mostrando o código de autorização.
    pub fn login_url(&self) -> Result<Url, AccountError> {
        let credentials = self.credentials()?;
        let redirect = Url::parse_with_params(
            "https://www.epicgames.com/id/api/redirect",
            [
                ("clientId", credentials.client_id.as_str()),
                ("responseType", "code"),
            ],
        )
        .expect("URL de redirecionamento fixa");
        Ok(Url::parse_with_params(
            "https://www.epicgames.com/id/login",
            [("redirectUrl", redirect.as_str())],
        )
        .expect("URL de login fixa"))
    }

    fn credentials(&self) -> Result<&Credentials, AccountError> {
        self.credentials
            .as_ref()
            .ok_or(AccountError::MissingCredentials)
    }

    pub async fn login_with_code(&self, code: &str) -> Result<Token, AccountError> {
        self.request_token(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("token_type", "eg1"),
        ])
        .await
    }

    pub async fn refresh(&self, refresh_token: &str) -> Result<Token, AccountError> {
        self.request_token(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
            ("token_type", "eg1"),
        ])
        .await
    }

    /// Pergunta ao servidor se a sessão ainda vale.
    pub async fn verify(&self, access_token: &str) -> Result<(), AccountError> {
        let url = format!("{}/account/api/oauth/verify", self.base);
        send(self.http.get(url).bearer_auth(access_token)).await?;
        Ok(())
    }

    /// Código de uso único com o qual um jogo entra na conta.
    pub async fn exchange_code(&self, access_token: &str) -> Result<String, AccountError> {
        #[derive(Deserialize)]
        struct Exchange {
            code: String,
        }
        let url = format!("{}/account/api/oauth/exchange", self.base);
        let response = send(self.http.get(url).bearer_auth(access_token)).await?;
        let exchange: Exchange = response.json().await.map_err(|_| AccountError::Decode)?;
        Ok(exchange.code)
    }

    /// Encerra a sessão no servidor.
    pub async fn revoke(&self, access_token: &str) -> Result<(), AccountError> {
        let url = format!(
            "{}/account/api/oauth/sessions/kill/{access_token}",
            self.base
        );
        send(self.http.delete(url).bearer_auth(access_token)).await?;
        Ok(())
    }

    async fn request_token(&self, form: &[(&str, &str)]) -> Result<Token, AccountError> {
        let credentials = self.credentials()?;
        let url = format!("{}/account/api/oauth/token", self.base);
        let request = self
            .http
            .post(url)
            .basic_auth(&credentials.client_id, Some(&credentials.client_secret))
            .form(form);
        let body = send(request).await?.bytes().await?;
        serde_json::from_slice(&body).map_err(|_| AccountError::Decode)
    }
}

async fn send(request: RequestBuilder) -> Result<Response, AccountError> {
    let response = request.send().await?;
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let code = response.json::<ErrorBody>().await.map_or_else(
        |_| translate("sem código de erro").to_owned(),
        |body| body.code,
    );
    Err(AccountError::Rejected {
        status: status.as_u16(),
        code,
    })
}
