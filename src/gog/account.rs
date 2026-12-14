//! Login da GOG: troca o código por um token e o renova.

use std::{fmt, time::Duration};

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use reqwest::{Client, StatusCode, Url};
use serde::{Deserialize, Serialize};

use crate::i18n::tr;

pub const BASE_URL: &str = "https://auth.gog.com";
/// Página em que o login termina, com o código no endereço.
pub const REDIRECT: &str = "https://embed.gog.com/on_login_success?origin=client";

/// Identificação do programa na GOG, de um arquivo da pessoa.
#[derive(Clone, Deserialize)]
pub struct Credentials {
    pub client_id: String,
    pub client_secret: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Token {
    pub user_id: String,
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at: DateTime<Utc>,
    #[serde(default)]
    pub name: Option<String>,
}

/// Os tokens nunca aparecem em mensagens.
impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Token")
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

impl Token {
    /// Com folga, para não vencer no meio de um pedido.
    pub fn is_fresh(&self, now: DateTime<Utc>) -> bool {
        self.expires_at - now > chrono::Duration::minutes(5)
    }
}

#[derive(Deserialize)]
struct Response {
    user_id: String,
    access_token: String,
    refresh_token: String,
    expires_in: u32,
}

pub fn login_url(credentials: &Credentials) -> Result<Url> {
    Ok(Url::parse_with_params(
        &format!("{BASE_URL}/auth"),
        [
            ("client_id", credentials.client_id.as_str()),
            ("redirect_uri", REDIRECT),
            ("response_type", "code"),
            ("layout", "client2"),
        ],
    )?)
}

/// O código, se `address` for mesmo a página final do login.
pub fn code_from(address: &str) -> Option<String> {
    let url = Url::parse(address).ok()?;
    let ours = url.scheme() == "https"
        && url.host_str() == Some("embed.gog.com")
        && url.path() == "/on_login_success";
    let (_, code) = url.query_pairs().find(|(name, _)| name == "code")?;
    (ours && !code.is_empty()).then(|| code.into_owned())
}

pub async fn sign_in(
    http: &Client,
    base: &str,
    credentials: &Credentials,
    code: &str,
) -> Result<Token> {
    let grant = [
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", REDIRECT),
    ];
    request(http, base, credentials, &grant).await
}

pub async fn renew(
    http: &Client,
    base: &str,
    credentials: &Credentials,
    refresh_token: &str,
) -> Result<Token> {
    let grant = [
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
    ];
    request(http, base, credentials, &grant).await
}

async fn request(
    http: &Client,
    base: &str,
    credentials: &Credentials,
    grant: &[(&str, &str)],
) -> Result<Token> {
    // A GOG só aceita estes dados no endereço; por isso nenhum erro pode mostrá-lo.
    let url = Url::parse_with_params(
        &format!("{base}/token"),
        [
            ("client_id", credentials.client_id.as_str()),
            ("client_secret", credentials.client_secret.as_str()),
        ]
        .iter()
        .chain(grant),
    )?;
    let response = http
        .get(url)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context(tr!("não consegui falar com a GOG"))?;
    match response.status() {
        status if status.is_success() => {}
        StatusCode::BAD_REQUEST | StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            bail!(tr!("a GOG recusou o login; entre de novo"))
        }
        status => bail!(tr!("a GOG respondeu com erro {status}")),
    }
    let token: Response = response
        .json()
        .await
        .map_err(reqwest::Error::without_url)
        .context(tr!("a GOG respondeu num formato inesperado"))?;
    Ok(Token {
        user_id: token.user_id,
        access_token: token.access_token,
        refresh_token: token.refresh_token,
        expires_at: Utc::now() + chrono::Duration::seconds(token.expires_in.into()),
        name: None,
    })
}
