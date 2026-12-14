//! Contas conectadas: um arquivo de token por conta, sempre renovado, e a conta padrão.

use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::ErrorKind,
    path::PathBuf,
};

use anyhow::{Context, Result, anyhow, bail};
use chrono::{TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use tracing::debug;

use crate::i18n::tr;
use crate::{
    api::account::{AccountClient, AccountError, Token},
    storage,
};

/// Renova um pouco antes de vencer, para o token não expirar no meio de um pedido.
const REFRESH_MARGIN: TimeDelta = TimeDelta::minutes(5);

/// Extrai o código do que o usuário colou: só o código ou o JSON inteiro da página.
pub fn parse_code(input: &str) -> Result<String> {
    #[derive(Deserialize)]
    struct Page {
        #[serde(rename = "authorizationCode")]
        code: Option<String>,
    }

    let input = input.trim();
    let code = if input.starts_with('{') {
        let page: Page = serde_json::from_str(input)
            .map_err(|_| anyhow!(tr!("o JSON colado está incompleto; cole só o código")))?;
        page.code.context(tr!(
            "a página não trouxe um código; entre na sua conta e tente de novo"
        ))?
    } else {
        input.trim_matches('"').to_owned()
    };
    if !is_plain_id(&code) {
        bail!(tr!(
            "isso não parece um código; copie o valor de \"authorizationCode\""
        ));
    }
    Ok(code)
}

fn is_plain_id(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

#[derive(Default, Serialize, Deserialize)]
struct Settings {
    #[serde(default)]
    default_account: Option<String>,
    /// Contas removidas pelo usuário: não voltam sozinhas pelo launcher oficial.
    #[serde(default)]
    ignored_accounts: BTreeSet<String>,
}

/// O que aconteceu com a conta vinda do launcher oficial.
#[derive(Debug, PartialEq, Eq)]
pub enum Adopted {
    New,
    Updated,
    Unchanged,
}

pub struct Added {
    pub token: Token,
    /// Falso quando a conta já estava conectada e só o token foi trocado.
    pub is_new: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Removal {
    Done,
    /// O arquivo foi apagado, mas a Epic não confirmou o fim da sessão.
    LocalOnly,
}

#[derive(Clone)]
pub struct Accounts {
    client: AccountClient,
    dir: PathBuf,
}

impl Accounts {
    pub fn login_url(&self) -> Result<reqwest::Url, AccountError> {
        self.client.login_url()
    }

    /// As contas da itch.io, que ficam na mesma pasta de configuração.
    pub fn itch(&self) -> crate::itch::accounts::Accounts {
        crate::itch::accounts::Accounts::new(&self.dir)
    }

    /// As contas da GOG, que ficam na mesma pasta de configuração.
    pub fn gog(&self) -> crate::gog::accounts::Accounts {
        crate::gog::accounts::Accounts::new(&self.dir)
    }

    /// `config_dir` é a pasta do epic-rs, não a de contas.
    pub fn new(client: AccountClient, config_dir: impl Into<PathBuf>) -> Self {
        Self {
            client,
            dir: config_dir.into(),
        }
    }

    /// Ids das contas conectadas, em ordem alfabética.
    pub fn ids(&self) -> Result<Vec<String>> {
        let dir = self.dir.join("accounts");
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
            ids.extend(id.filter(|id| is_plain_id(id)).map(str::to_owned));
        }
        ids.sort();
        Ok(ids)
    }

    pub fn save(&self, token: &Token) -> Result<()> {
        storage::write_secret(&self.token_path(&token.account_id)?, token)
    }

    pub fn load(&self, id: &str) -> Result<Token> {
        let path = self.token_path(id)?;
        let bytes =
            storage::read_secret(&path)?.with_context(|| tr!("a conta {id} não está conectada"))?;
        // O erro original poderia citar trechos do arquivo.
        serde_json::from_slice(&bytes).map_err(|_| {
            anyhow!(tr!(
                "{} está corrompido; rode `epic-rs account add` de novo",
                path.display()
            ))
        })
    }

    /// Acha a conta pelo id ou pelo nome, sem diferenciar maiúsculas.
    pub fn resolve(&self, name: &str) -> Result<String> {
        let ids = self.ids()?;
        if ids.iter().any(|id| id == name) {
            return Ok(name.to_owned());
        }
        let wanted = name.to_lowercase();
        let mut matches = ids.into_iter().filter(|id| {
            self.load(id)
                .ok()
                .and_then(|token| token.display_name)
                .is_some_and(|name| name.to_lowercase() == wanted)
        });
        let found = matches.next().with_context(|| {
            tr!("nenhuma conta conectada se chama \"{name}\"; veja `epic-rs account list`")
        })?;
        if matches.next().is_some() {
            bail!(tr!(
                "mais de uma conta se chama \"{name}\"; use o id mostrado em `account list`"
            ));
        }
        Ok(found)
    }

    /// Troca o código por um token e guarda a conta. A primeira vira a padrão.
    pub async fn add(&self, code: &str) -> Result<Added> {
        let token = self.client.login_with_code(code).await.context(tr!(
            "o login falhou; o código vale por pouco tempo e só uma vez"
        ))?;
        let id = &token.account_id;
        let _lock = self.lock_account(id).await?;
        let is_new = !self.ids()?.contains(id);
        self.save(&token)?;

        self.welcome(id).await?;
        Ok(Added { token, is_new })
    }

    /// Aproveita o login do launcher oficial, sem trocar um token mais novo por
    /// um mais velho nem trazer de volta uma conta que o usuário removeu.
    pub async fn adopt(&self, token: &Token) -> Result<Adopted> {
        let id = &token.account_id;
        let _lock = self.lock_account(id).await?;
        let is_new = !self.ids()?.contains(id);
        if is_new && self.settings()?.ignored_accounts.contains(id) {
            return Ok(Adopted::Unchanged);
        }
        // Um arquivo corrompido também é substituído.
        if !is_new
            && self
                .load(id)
                .is_ok_and(|saved| saved.expires_at >= token.expires_at)
        {
            return Ok(Adopted::Unchanged);
        }
        self.save(token)?;
        self.welcome(id).await?;
        Ok(if is_new {
            Adopted::New
        } else {
            Adopted::Updated
        })
    }

    /// Desfaz o efeito de uma remoção anterior, a pedido do usuário.
    pub async fn unignore(&self, id: &str) -> Result<()> {
        let _lock = self.lock_settings().await?;
        let mut settings = self.settings()?;
        if settings.ignored_accounts.remove(id) {
            self.save_settings(&settings)?;
        }
        Ok(())
    }

    /// Ajusta as configurações depois de conectar uma conta.
    async fn welcome(&self, id: &str) -> Result<()> {
        let _lock = self.lock_settings().await?;
        let mut settings = self.settings()?;
        settings.ignored_accounts.remove(id);
        if self.default_id()?.is_none() {
            settings.default_account = Some(id.to_owned());
        }
        self.save_settings(&settings)
    }

    /// Conta padrão, se houver uma e ela ainda estiver conectada.
    pub fn default_id(&self) -> Result<Option<String>> {
        let ids = self.ids()?;
        Ok(self
            .settings()?
            .default_account
            .filter(|id| ids.contains(id)))
    }

    pub async fn set_default(&self, id: &str) -> Result<()> {
        let _lock = self.lock_settings().await?;
        if !self.ids()?.iter().any(|known| known == id) {
            bail!(tr!("a conta {id} não está conectada"));
        }
        let mut settings = self.settings()?;
        settings.default_account = Some(id.to_owned());
        self.save_settings(&settings)
    }

    /// Token válido da conta, renovado se estiver perto de vencer.
    pub async fn access_token(&self, id: &str) -> Result<Token> {
        self.current(id, false).await
    }

    /// Renova mesmo que o token atual ainda valha.
    pub async fn force_refresh(&self, id: &str) -> Result<Token> {
        self.current(id, true).await
    }

    /// Confirma com o servidor que a sessão está ativa.
    pub async fn verify(&self, token: &Token) -> Result<()> {
        self.client
            .verify(&token.access_token)
            .await
            .map_err(explain)
    }

    /// Código de uso único com o qual um jogo entra na conta.
    pub async fn exchange_code(&self, id: &str) -> Result<String> {
        let token = self.access_token(id).await?;
        self.client
            .exchange_code(&token.access_token)
            .await
            .map_err(explain)
    }

    /// Encerra a sessão e apaga o token, mesmo sem internet.
    pub async fn remove(&self, id: &str) -> Result<Removal> {
        let path = self.token_path(id)?;
        let _lock = self.lock_account(id).await?;
        if !path.exists() {
            bail!(tr!("a conta {id} não está conectada"));
        }
        let revoked = match self.load(id) {
            Ok(token) => self
                .client
                .revoke(&token.access_token)
                .await
                .map_err(Into::into),
            Err(error) => Err(error),
        };
        fs::remove_file(&path).with_context(|| tr!("não consegui apagar {}", path.display()))?;

        let _settings = self.lock_settings().await?;
        let mut settings = self.settings()?;
        settings.ignored_accounts.insert(id.to_owned());
        if self.default_id()?.is_none() {
            // Só escolhe sozinho quando não há dúvida.
            let mut ids = self.ids()?;
            settings.default_account = if ids.len() == 1 { ids.pop() } else { None };
        }
        self.save_settings(&settings)?;
        Ok(match revoked {
            Ok(()) => Removal::Done,
            Err(error) => {
                debug!("a sessão não foi encerrada no servidor: {error:#}");
                Removal::LocalOnly
            }
        })
    }

    async fn current(&self, id: &str, force: bool) -> Result<Token> {
        // Lê só depois de travar: outro processo pode ter acabado de renovar, e
        // o refresh token antigo já não serviria.
        let _lock = self.lock_account(id).await?;
        let token = self.load(id)?;
        let now = Utc::now();
        if !force && token.expires_at > now + REFRESH_MARGIN {
            return Ok(token);
        }
        if token.refresh_expires_at <= now {
            bail!(tr!("a sessão expirou; rode `epic-rs account add` de novo"));
        }
        debug!(conta = token.name(), "renovando o token");
        let token = self
            .client
            .refresh(&token.refresh_token)
            .await
            .map_err(explain)?;
        if token.account_id != id {
            bail!(tr!(
                "a Epic devolveu o token de outra conta; nada foi alterado"
            ));
        }
        self.save(&token)?;
        Ok(token)
    }

    fn token_path(&self, id: &str) -> Result<PathBuf> {
        self.account_file(id, "json")
    }

    /// O id vira nome de arquivo, então não pode conter `/` nem `..`.
    fn account_file(&self, id: &str, extension: &str) -> Result<PathBuf> {
        if !is_plain_id(id) {
            bail!(tr!("id de conta inválido"));
        }
        Ok(self.dir.join("accounts").join(format!("{id}.{extension}")))
    }

    async fn lock_account(&self, id: &str) -> Result<File> {
        storage::lock(self.account_file(id, "lock")?).await
    }

    fn settings_path(&self) -> PathBuf {
        self.dir.join("settings.json")
    }

    async fn lock_settings(&self) -> Result<File> {
        storage::lock(self.dir.join("settings.lock")).await
    }

    fn settings(&self) -> Result<Settings> {
        let path = self.settings_path();
        match storage::read_private(&path)? {
            Some(bytes) => serde_json::from_slice(&bytes)
                .with_context(|| tr!("{} está corrompido", path.display())),
            None => Ok(Settings::default()),
        }
    }

    fn save_settings(&self, settings: &Settings) -> Result<()> {
        storage::write_private(&self.settings_path(), settings)
    }
}

fn explain(error: AccountError) -> anyhow::Error {
    let needs_login = matches!(
        error,
        AccountError::Rejected {
            status: 400 | 401,
            ..
        }
    );
    let error = anyhow::Error::new(error);
    if needs_login {
        error.context(tr!(
            "a sessão não vale mais; rode `epic-rs account add` de novo"
        ))
    } else {
        error
    }
}
