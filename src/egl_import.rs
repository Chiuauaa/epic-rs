//! Importa as credenciais do launcher oficial (EGL v2) do keyring do sistema.

use anyhow::{Context, Result, anyhow};
use chrono::{DateTime, TimeZone, Utc};
use serde::Deserialize;

use crate::api::account::Token;
use crate::i18n::tr;

/// Lê o token do keyring onde o EGL v2 guarda as credenciais.
pub async fn import_from_egl() -> Result<Token> {
    let creds_json = read_keyring_secret("com.epicgames.eglv2.prod")
        .await
        .context(tr!(
            "não achei as credenciais do launcher no keyring; ele está instalado e logado?"
        ))?;

    let creds: EglCredentials = serde_json::from_str(&creds_json).context(tr!(
        "as credenciais do launcher estão num formato inesperado"
    ))?;

    let access_token = creds.access_token.access_token;
    let account_id = creds.access_token.account_id;
    let expires_at = ms_to_datetime(creds.access_token.expires_at_ms)?;
    let refresh_expires_at = ms_to_datetime(creds.access_token.refresh_expires_at_ms)?;
    let refresh_token = creds.refresh_token;

    // Buscar o display_name do auth.json do EGL
    let display_name = read_egl_display_name();

    Ok(Token {
        access_token,
        expires_at,
        refresh_token,
        refresh_expires_at,
        account_id,
        display_name,
    })
}

#[derive(Deserialize)]
struct EglCredentials {
    refresh_token: String,
    access_token: EglAccessToken,
}

#[derive(Deserialize)]
struct EglAccessToken {
    access_token: String,
    account_id: String,
    expires_at_ms: i64,
    refresh_expires_at_ms: i64,
}

fn ms_to_datetime(ms: i64) -> Result<DateTime<Utc>> {
    Utc.timestamp_millis_opt(ms)
        .single()
        .context(tr!("timestamp inválido nas credenciais do launcher"))
}

async fn read_keyring_secret(service: &str) -> Result<String> {
    anyhow::ensure!(
        !cfg!(windows),
        tr!(
            "no Windows não dá para aproveitar o login do launcher oficial; entre na conta pela janela ou com `epic-rs account add`"
        )
    );
    // Usa secret-tool, que é parte do libsecret e vem instalado na maioria dos Linux
    let output = tokio::process::Command::new("secret-tool")
        .args(["lookup", "service", service])
        .kill_on_drop(true)
        .output()
        .await
        .context(tr!("não consegui rodar secret-tool; instale libsecret"))?;

    if !output.status.success() {
        return Err(anyhow!(tr!(
            "secret-tool não encontrou as credenciais (service={service})"
        )));
    }

    String::from_utf8(output.stdout).context(tr!("as credenciais do keyring não são UTF-8 válido"))
}

fn read_egl_display_name() -> Option<String> {
    #[derive(Deserialize)]
    struct AuthJson {
        prod: Option<ProdInfo>,
    }
    #[derive(Deserialize)]
    struct ProdInfo {
        account_info: Option<AccountInfo>,
    }
    #[derive(Deserialize)]
    struct AccountInfo {
        display_name: Option<String>,
    }

    let data_dir =
        dirs_next().or_else(|| std::env::var_os("HOME").map(std::path::PathBuf::from))?;
    let path = data_dir.join(".local/share/com.epicgames.eglv2/auth/auth.json");
    let content = std::fs::read_to_string(path).ok()?;
    let auth: AuthJson = serde_json::from_str(&content).ok()?;
    auth.prod?.account_info?.display_name
}

fn dirs_next() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME").map(std::path::PathBuf::from)
}
