use std::{fs, time::Duration};
#[cfg(unix)]
use std::{os::unix::fs::PermissionsExt, path::Path};

use chrono::{TimeDelta, Utc};
use epic_rs::{
    accounts::{Accounts, Adopted, Removal, parse_code},
    api::account::{AccountClient, AccountError, Credentials, Token},
};
use serde_json::json;
use tempfile::TempDir;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_string_contains, header, header_regex, method, path},
};

const TOKEN_PATH: &str = "/account/api/oauth/token";
const OFFLINE: &str = "http://127.0.0.1:1";

/// Token da conta `id`; `name` distingue versões do mesmo token.
fn account(id: &str, name: &str, minutes: i64) -> Token {
    Token {
        access_token: format!("access-{name}"),
        expires_at: Utc::now() + TimeDelta::minutes(minutes),
        refresh_token: format!("refresh-{name}"),
        refresh_expires_at: Utc::now() + TimeDelta::hours(8),
        account_id: id.into(),
        display_name: Some(format!("Nome{id}")),
    }
}

fn token(name: &str, minutes: i64) -> Token {
    account("conta", name, minutes)
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn client(base: &str) -> AccountClient {
    AccountClient::new(base, Some(Credentials::new("test-id", "test-secret"))).unwrap()
}

#[tokio::test]
async fn login_requires_a_configured_client() {
    let client = AccountClient::new(OFFLINE, None).unwrap();
    assert!(matches!(
        client.login_url(),
        Err(AccountError::MissingCredentials)
    ));
    assert!(matches!(
        client.login_with_code("test-code").await,
        Err(AccountError::MissingCredentials)
    ));
}

#[test]
fn login_uses_local_client_id_and_keeps_secret_out_of_url() {
    let config = TempDir::new().unwrap();
    fs::write(
        config.path().join("oauth.json"),
        r#"{"client_id":"example-client","client_secret":"example-secret"}"#,
    )
    .unwrap();
    let client = AccountClient::for_epic(config.path()).unwrap();
    let url = client.login_url().unwrap();
    let redirect = url
        .query_pairs()
        .find(|(name, _)| name == "redirectUrl")
        .unwrap()
        .1;
    let redirect = reqwest::Url::parse(&redirect).unwrap();
    assert!(
        redirect
            .query_pairs()
            .any(|(name, value)| { name == "clientId" && value == "example-client" })
    );
    assert!(!url.as_str().contains("example-secret"));
}

fn accounts(base: &str, dir: &TempDir) -> Accounts {
    Accounts::new(client(base), dir.path().join("epic-rs"))
}

/// Contas já salvas, sem servidor.
fn saved(dir: &TempDir, tokens: &[Token]) -> Accounts {
    let accounts = accounts(OFFLINE, dir);
    for token in tokens {
        accounts.save(token).unwrap();
    }
    accounts
}

async fn serve_login(server: &MockServer, code: &str, token: Token) {
    Mock::given(method("POST"))
        .and(path(TOKEN_PATH))
        .and(header_regex("authorization", "^Basic .+"))
        .and(body_string_contains("grant_type=authorization_code"))
        .and(body_string_contains(format!("code={code}")))
        .and(body_string_contains("token_type=eg1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(token))
        .mount(server)
        .await;
}

#[tokio::test]
async fn rejection_exposes_code_but_not_secrets() {
    let server = MockServer::start().await;
    Mock::given(path(TOKEN_PATH))
        .respond_with(ResponseTemplate::new(400).set_body_json(
            json!({"errorCode": "errors.com.epicgames.teste", "errorMessage": "segredo-xyz"}),
        ))
        .mount(&server)
        .await;
    let client = client(&server.uri());
    let error = client.login_with_code("segredo-xyz").await.unwrap_err();
    assert!(
        matches!(&error, AccountError::Rejected { status: 400, code }
        if code == "errors.com.epicgames.teste")
    );
    assert!(!format!("{error} {error:?}").contains("segredo-xyz"));
}

#[tokio::test]
async fn network_error_does_not_leak_token_in_url() {
    let client = client(OFFLINE);
    let error = client.revoke("segredo-xyz").await.unwrap_err();
    assert!(matches!(error, AccountError::Network(_)));
    assert!(!format!("{:#} {error:?}", anyhow::anyhow!("{error:?}")).contains("segredo-xyz"));
}

#[test]
fn token_debug_hides_secrets() {
    let text = format!("{:?}", token("xyz", 10));
    assert!(text.contains("conta"));
    assert!(!text.contains("access-xyz") && !text.contains("refresh-xyz"));
}

#[test]
fn parse_code_accepts_common_pastes() {
    for input in [
        "abc123",
        "  abc123\n",
        "\"abc123\"",
        r#"{"redirectUrl":"x","authorizationCode":"abc123","sid":null}"#,
    ] {
        assert_eq!(parse_code(input).unwrap(), "abc123");
    }
    for input in [
        "",
        "  ",
        "{",
        r#"{"authorizationCode":null}"#,
        "abc 123",
        "https://x/y",
    ] {
        assert!(parse_code(input).is_err(), "deveria recusar {input:?}");
    }
    assert!(!format!("{:#}", parse_code("segredo xyz").unwrap_err()).contains("segredo"));
}

#[tokio::test]
async fn each_account_gets_its_own_private_file() {
    let server = MockServer::start().await;
    serve_login(&server, "aaa", account("A", "a", 120)).await;
    serve_login(&server, "bbb", account("B", "b", 120)).await;
    let dir = TempDir::new().unwrap();
    let accounts = accounts(&server.uri(), &dir);
    assert!(accounts.add("aaa").await.unwrap().is_new);
    assert!(accounts.add("bbb").await.unwrap().is_new);

    assert_eq!(accounts.ids().unwrap(), ["A", "B"]);
    for (id, access) in [("A", "access-a"), ("B", "access-b")] {
        let file = dir.path().join(format!("epic-rs/accounts/{id}.json"));
        #[cfg(unix)]
        assert_eq!(mode(&file), 0o600);
        // No Windows quem protege é a cifra.
        let readable = String::from_utf8_lossy(&fs::read(&file).unwrap()).contains(access);
        assert_eq!(readable, cfg!(unix));
        assert_eq!(accounts.load(id).unwrap().access_token, access);
    }
    #[cfg(unix)]
    assert_eq!(mode(&dir.path().join("epic-rs/accounts")), 0o700);
    // A primeira vira a padrão e a segunda não toma o lugar dela.
    assert_eq!(accounts.default_id().unwrap().as_deref(), Some("A"));
    assert!(!accounts.add("aaa").await.unwrap().is_new);
}

#[tokio::test]
async fn account_id_cannot_escape_folder() {
    let server = MockServer::start().await;
    serve_login(&server, "aaa", account("../fora", "a", 120)).await;
    let dir = TempDir::new().unwrap();
    assert!(accounts(&server.uri(), &dir).add("aaa").await.is_err());
    assert!(!dir.path().join("epic-rs/fora.json").exists());
}

#[cfg(unix)]
#[test]
fn load_tightens_loose_permissions() {
    let dir = TempDir::new().unwrap();
    let accounts = saved(&dir, &[token("a", 10)]);
    let file = dir.path().join("epic-rs/accounts/conta.json");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    accounts.load("conta").unwrap();
    assert_eq!(mode(&file), 0o600);
}

#[tokio::test]
async fn corrupted_account_does_not_break_the_others() {
    let dir = TempDir::new().unwrap();
    let accounts = saved(&dir, &[account("A", "a", 60), account("B", "b", 60)]);
    fs::write(dir.path().join("epic-rs/accounts/A.json"), "{quebrado").unwrap();
    let error = format!("{:#}", accounts.load("A").unwrap_err());
    assert!(error.contains("account add"));
    assert_eq!(accounts.resolve("nomeb").unwrap(), "B");
    assert_eq!(
        accounts.access_token("B").await.unwrap().access_token,
        "access-b"
    );
    assert_eq!(accounts.remove("A").await.unwrap(), Removal::LocalOnly);
    assert_eq!(accounts.ids().unwrap(), ["B"]);
}

#[test]
fn resolve_by_name_or_id() {
    let dir = TempDir::new().unwrap();
    let mut twin = account("C", "c", 60);
    twin.display_name = Some("NomeB".into());
    let accounts = saved(&dir, &[account("A", "a", 60), account("B", "b", 60), twin]);
    assert_eq!(accounts.resolve("NOMEA").unwrap(), "A");
    assert_eq!(accounts.resolve("B").unwrap(), "B");
    assert!(format!("{:#}", accounts.resolve("NomeB").unwrap_err()).contains("mais de uma"));
    assert!(accounts.resolve("ninguem").is_err());
}

#[tokio::test]
async fn default_follows_choice_and_removal() {
    let dir = TempDir::new().unwrap();
    let accounts = saved(&dir, &[account("A", "a", 60), account("B", "b", 60)]);
    accounts.set_default("B").await.unwrap();
    assert_eq!(accounts.default_id().unwrap().as_deref(), Some("B"));
    accounts.remove("B").await.unwrap();
    // Sobrou só uma: ela vira a padrão.
    assert_eq!(accounts.default_id().unwrap().as_deref(), Some("A"));
    accounts.remove("A").await.unwrap();
    assert_eq!(accounts.default_id().unwrap(), None);
}

#[tokio::test]
async fn valid_token_needs_no_network() {
    let dir = TempDir::new().unwrap();
    let accounts = saved(&dir, &[token("bom", 60)]);
    let token = accounts.access_token("conta").await.unwrap();
    assert_eq!(token.access_token, "access-bom");
}

#[tokio::test]
async fn simultaneous_refreshes_call_server_once_and_touch_one_account() {
    let server = MockServer::start().await;
    Mock::given(path(TOKEN_PATH))
        .and(body_string_contains("grant_type=refresh_token"))
        .and(body_string_contains("refresh_token=refresh-velho"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(token("novo", 120))
                .set_delay(Duration::from_millis(200)),
        )
        .expect(1)
        .mount(&server)
        .await;
    let dir = TempDir::new().unwrap();
    saved(&dir, &[token("velho", 2), account("B", "b", 60)]);
    let (one, two) = (accounts(&server.uri(), &dir), accounts(&server.uri(), &dir));
    let (a, b) = tokio::join!(one.access_token("conta"), two.access_token("conta"));
    assert_eq!(a.unwrap().access_token, "access-novo");
    assert_eq!(b.unwrap().access_token, "access-novo");
    assert_eq!(one.load("conta").unwrap().refresh_token, "refresh-novo");
    assert_eq!(one.load("B").unwrap().refresh_token, "refresh-b");
}

#[tokio::test]
async fn refresh_for_another_account_is_refused() {
    let server = MockServer::start().await;
    Mock::given(path(TOKEN_PATH))
        .respond_with(ResponseTemplate::new(200).set_body_json(account("B", "b", 120)))
        .mount(&server)
        .await;
    let dir = TempDir::new().unwrap();
    saved(&dir, &[account("A", "a", -1)]);
    let accounts = accounts(&server.uri(), &dir);
    assert!(accounts.access_token("A").await.is_err());
    assert_eq!(accounts.load("A").unwrap().access_token, "access-a");
}

#[tokio::test]
async fn network_failure_keeps_saved_token() {
    let dir = TempDir::new().unwrap();
    let accounts = saved(&dir, &[token("velho", -1)]);
    let error = accounts.access_token("conta").await.unwrap_err();
    assert!(!format!("{error:#}").contains("account add"));
    assert_eq!(
        accounts.load("conta").unwrap().refresh_token,
        "refresh-velho"
    );
}

#[tokio::test]
async fn rejected_or_expired_refresh_asks_for_login() {
    let server = MockServer::start().await;
    Mock::given(path(TOKEN_PATH))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({"errorCode": "x"})))
        .expect(1)
        .mount(&server)
        .await;
    let dir = TempDir::new().unwrap();
    let mut expired = account("B", "b", -1);
    expired.refresh_expires_at = Utc::now() - TimeDelta::hours(1);
    saved(&dir, &[account("A", "a", -1), expired]);
    let accounts = accounts(&server.uri(), &dir);
    for id in ["A", "B"] {
        let error = accounts.access_token(id).await.unwrap_err();
        assert!(format!("{error:#}").contains("account add"));
    }
}

#[tokio::test]
async fn remove_revokes_only_that_account() {
    let server = MockServer::start().await;
    Mock::given(method("DELETE"))
        .and(path("/account/api/oauth/sessions/kill/access-a"))
        .and(header("authorization", "Bearer access-a"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    let dir = TempDir::new().unwrap();
    saved(&dir, &[account("A", "a", 60), account("B", "b", 60)]);
    let accounts = accounts(&server.uri(), &dir);
    assert_eq!(accounts.remove("A").await.unwrap(), Removal::Done);
    assert_eq!(accounts.ids().unwrap(), ["B"]);
    assert!(accounts.remove("A").await.is_err());
}

#[tokio::test]
async fn offline_remove_still_deletes_file() {
    let dir = TempDir::new().unwrap();
    let accounts = saved(&dir, &[token("a", 60)]);
    assert_eq!(accounts.remove("conta").await.unwrap(), Removal::LocalOnly);
    assert!(accounts.ids().unwrap().is_empty());
}

#[tokio::test]
async fn launcher_account_is_adopted_and_kept_fresh() {
    let dir = TempDir::new().unwrap();
    let accounts = accounts(OFFLINE, &dir);
    let first = token("a", 60);
    assert_eq!(accounts.adopt(&first).await.unwrap(), Adopted::New);
    assert_eq!(accounts.default_id().unwrap().as_deref(), Some("conta"));
    assert_eq!(accounts.adopt(&first).await.unwrap(), Adopted::Unchanged);

    let newer = token("b", 120);
    assert_eq!(accounts.adopt(&newer).await.unwrap(), Adopted::Updated);
    // Um token mais velho não substitui o atual.
    assert_eq!(accounts.adopt(&first).await.unwrap(), Adopted::Unchanged);
    assert_eq!(accounts.load("conta").unwrap().access_token, "access-b");
}

#[tokio::test]
async fn second_launcher_account_is_added_without_stealing_default() {
    let dir = TempDir::new().unwrap();
    let accounts = accounts(OFFLINE, &dir);
    accounts.adopt(&account("A", "a", 60)).await.unwrap();
    accounts.adopt(&account("B", "b", 60)).await.unwrap();
    assert_eq!(accounts.ids().unwrap(), ["A", "B"]);
    assert_eq!(accounts.default_id().unwrap().as_deref(), Some("A"));
}

#[tokio::test]
async fn removed_account_only_returns_when_asked() {
    let dir = TempDir::new().unwrap();
    let accounts = saved(&dir, &[token("a", 60)]);
    accounts.remove("conta").await.unwrap();
    let newer = token("b", 120);
    assert_eq!(accounts.adopt(&newer).await.unwrap(), Adopted::Unchanged);
    assert!(accounts.ids().unwrap().is_empty());
    accounts.unignore("conta").await.unwrap();
    assert_eq!(accounts.adopt(&newer).await.unwrap(), Adopted::New);
}
