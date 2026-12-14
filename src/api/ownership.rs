//! Comprovante de posse que alguns jogos conferem ao abrir.

use anyhow::{Context, Result, ensure};
use reqwest::Client;

use crate::i18n::tr;

pub const BASE_URL: &str =
    "https://ecommerceintegration-public-service-ecomprod02.ol.epicgames.com";

pub async fn fetch_token(
    http: &Client,
    access_token: &str,
    base: &str,
    account_id: &str,
    namespace: &str,
    catalog_item_id: &str,
) -> Result<Vec<u8>> {
    let url = format!(
        "{base}/ecommerceintegration/api/public/platforms/EPIC/identities/{account_id}/ownershipToken"
    );
    let bytes = http
        .post(url)
        .bearer_auth(access_token)
        .form(&[("nsCatalogItemId", format!("{namespace}:{catalog_item_id}"))])
        .send()
        .await
        .context(tr!("não consegui pedir o comprovante de posse"))?
        .error_for_status()
        .context(tr!("a Epic recusou o comprovante de posse"))?
        .bytes()
        .await?;
    ensure!(
        !bytes.is_empty(),
        tr!("a Epic devolveu um comprovante de posse vazio")
    );
    Ok(bytes.into())
}
