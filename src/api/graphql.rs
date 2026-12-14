//! Consultas ao serviço de dados da loja.

use anyhow::{Context, Result, anyhow};
use reqwest::{
    Client,
    header::{COOKIE, HeaderValue},
};
use serde_json::{Value, json};

use crate::i18n::tr;

pub const BASE_URL: &str = "https://store.epicgames.com";

/// O campo `data` da resposta. Parte dele pode faltar quando algo não existe.
pub async fn ask(
    http: &Client,
    base: &str,
    access_token: Option<&str>,
    query: &str,
    variables: &Value,
) -> Result<Value> {
    let mut request = http
        .post(format!("{base}/graphql"))
        .json(&json!({ "query": query, "variables": variables }));
    if let Some(token) = access_token {
        // A loja lê a sessão deste cookie, e não do cabeçalho de autorização.
        let mut cookie = HeaderValue::from_str(&format!("EPIC_EG1={token}"))
            .map_err(|_| anyhow!(tr!("a sessão da conta é inválida")))?;
        cookie.set_sensitive(true);
        request = request.header(COOKIE, cookie);
    }
    let mut answer: Value = request
        .send()
        .await
        .context(tr!("não consegui falar com a loja"))?
        .error_for_status()
        .context(tr!("a loja recusou a consulta"))?
        .json()
        .await
        .context(tr!("a loja respondeu num formato inesperado"))?;
    Ok(answer["data"].take())
}
