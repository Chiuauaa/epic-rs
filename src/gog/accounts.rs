//! Contas da GOG conectadas: um arquivo por conta, separado das da Epic.

use std::{
    collections::HashSet,
    fs::{self, File},
    io::ErrorKind,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, anyhow, ensure};
use chrono::Utc;
use reqwest::{Client, Url};
use serde::Deserialize;

use super::{
    PREFIX,
    account::{self, Credentials, Token},
    library,
};
use crate::i18n::tr;
use crate::{api::http_client, storage};

#[derive(Clone)]
pub struct Accounts {
    config_dir: PathBuf,
    /// Endereços trocáveis nos testes.
    auth: String,
    site: String,
}

impl Accounts {
    pub fn new(config_dir: &Path) -> Self {
        Self::with_servers(config_dir, account::BASE_URL, library::BASE_URL)
    }

    pub fn with_servers(config_dir: &Path, auth: &str, site: &str) -> Self {
        Self {
            config_dir: config_dir.to_owned(),
            auth: auth.to_owned(),
            site: site.to_owned(),
        }
    }

    fn credentials(&self) -> Result<Credentials> {
        let bytes = storage::read_private(&self.config_dir.join("gog-oauth.json"))?.context(
            tr!("configure o cliente OAuth da GOG em gog-oauth.json para conectar uma conta"),
        )?;
        // O erro original poderia citar trechos do arquivo.
        serde_json::from_slice(&bytes).map_err(|_| {
            anyhow!(tr!(
                "gog-oauth.json inválido; confira client_id e client_secret"
            ))
        })
    }

    pub fn login_url(&self) -> Result<Url> {
        account::login_url(&self.credentials()?)
    }

    /// Contas conectadas, como `gog-<número>`.
    pub fn ids(&self) -> Result<Vec<String>> {
        let dir = self.config_dir.join("gog");
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(error).with_context(|| tr!("não consegui ler {}", dir.display()));
            }
        };
        let mut ids = Vec::new();
        for entry in entries {
            let name = entry?.file_name();
            let id = name.to_str().and_then(|name| name.strip_suffix(".json"));
            ids.extend(
                id.filter(|id| is_number(id))
                    .map(|id| format!("{PREFIX}{id}")),
            );
        }
        ids.sort();
        Ok(ids)
    }

    /// Só números: o resto poderia sair da pasta.
    fn path(&self, id: &str, extension: &str) -> Result<PathBuf> {
        let number = id.strip_prefix(PREFIX).unwrap_or(id);
        ensure!(
            is_number(number),
            tr!("a GOG respondeu num formato inesperado")
        );
        Ok(self
            .config_dir
            .join("gog")
            .join(format!("{number}.{extension}")))
    }

    async fn lock(&self, id: &str) -> Result<File> {
        storage::lock(self.path(id, "lock")?).await
    }

    pub fn load(&self, id: &str) -> Result<Token> {
        let bytes = storage::read_secret(&self.path(id, "json")?)?
            .with_context(|| tr!("a conta {id} não está conectada"))?;
        serde_json::from_slice(&bytes)
            .map_err(|_| anyhow!(tr!("a GOG recusou o login; entre de novo")))
    }

    /// Troca o código por um token e guarda a conta. Devolve o código dela.
    pub async fn add(&self, code: &str) -> Result<(String, Token)> {
        let http = http_client()?;
        let mut token = account::sign_in(&http, &self.auth, &self.credentials()?, code).await?;
        // Sem o nome, a tela mostra o número.
        token.name = user_name(&http, &self.site, &token.access_token).await.ok();
        let id = format!("{PREFIX}{}", token.user_id);
        let _lock = self.lock(&id).await?;
        storage::write_secret(&self.path(&id, "json")?, &token)?;
        Ok((id, token))
    }

    /// Token válido, renovado se estiver perto de vencer.
    pub async fn access_token(&self, id: &str) -> Result<String> {
        let token = self.load(id)?;
        if token.is_fresh(Utc::now()) {
            return Ok(token.access_token);
        }
        // Cada renovação troca o token seguinte; duas ao mesmo tempo perderiam a conta.
        let _lock = self.lock(id).await?;
        let old = self.load(id)?;
        if old.is_fresh(Utc::now()) {
            return Ok(old.access_token);
        }
        let mut token = account::renew(
            &http_client()?,
            &self.auth,
            &self.credentials()?,
            &old.refresh_token,
        )
        .await?;
        token.name = old.name;
        storage::write_secret(&self.path(id, "json")?, &token)?;
        Ok(token.access_token)
    }

    /// Esquece a conta neste computador.
    pub async fn remove(&self, id: &str) -> Result<()> {
        let path = self.path(id, "json")?;
        let _lock = self.lock(id).await?;
        fs::remove_file(&path).with_context(|| tr!("não consegui apagar {}", path.display()))
    }

    /// Códigos de tudo que a conta possui, complementos incluídos.
    pub async fn owned(&self, id: &str) -> Result<HashSet<String>> {
        #[derive(Deserialize)]
        struct Games {
            owned: Vec<u64>,
        }
        let games: Games = http_client()?
            .get(format!("{}/user/data/games", self.site))
            .bearer_auth(self.access_token(id).await?)
            .send()
            .await
            .context(tr!("não consegui falar com a GOG"))?
            .error_for_status()
            .context(tr!("a GOG recusou a consulta da biblioteca"))?
            .json()
            .await
            .context(tr!("a GOG respondeu num formato inesperado"))?;
        Ok(games.owned.iter().map(u64::to_string).collect())
    }

    pub async fn library(&self, id: &str) -> Result<Vec<library::Game>> {
        library::fetch(&http_client()?, &self.site, &self.access_token(id).await?).await
    }
}

fn is_number(text: &str) -> bool {
    !text.is_empty() && text.len() <= 20 && text.bytes().all(|byte| byte.is_ascii_digit())
}

async fn user_name(http: &Client, site: &str, access_token: &str) -> Result<String> {
    #[derive(Deserialize)]
    struct User {
        username: String,
    }
    let user: User = http
        .get(format!("{site}/userData.json"))
        .bearer_auth(access_token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(user.username)
}
