#![cfg(unix)]

use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf};

use epic_rs::{
    api::{catalog::CatalogItem, ownership},
    installed::Installed,
    launch::{Home, Prefix, Session, arguments, executable, proton, remove_homes},
};
use serde_json::json;
use tempfile::TempDir;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_string_contains, header, method, path},
};

fn game(path: PathBuf) -> Installed {
    Installed {
        title: "Jogo".into(),
        version: "1".into(),
        path,
        launch_exe: "Bin\\Jogo.exe".into(),
        launch_command: r#"-mapa="C:\a b\c" -x ""#.trim_end_matches('"').into(),
        complete: true,
        official: false,
        deployment_id: None,
        addon_of: None,
    }
}

#[test]
fn builds_arguments() {
    let session = Session {
        app_name: "App",
        namespace: "ns",
        account_id: "id",
        account_name: "Nome Com Espaço",
        exchange_code: "codigo",
        ownership_token: Some("/jogos/posse.ovt".as_ref()),
    };
    let mut game = game("/jogos".into());
    let args: Vec<String> = arguments(&game, Some("-extra"), &session)
        .unwrap()
        .into_iter()
        .map(|arg| arg.into_string().unwrap())
        .collect();
    assert_eq!(args[..3], [r"-mapa=C:\a b\c", "-x", "-extra"]);
    for expected in [
        "-AUTH_PASSWORD=codigo",
        "-AUTH_TYPE=exchangecode",
        "-epicusername=Nome Com Espaço",
        "-epicsandboxid=ns",
        r"-epicovt=Z:\jogos\posse.ovt",
    ] {
        assert!(args.iter().any(|arg| arg == expected), "{expected}");
    }
    assert!(!args.iter().any(|arg| arg.contains("deployment")));
    game.deployment_id = Some("abc".into());
    let args = arguments(&game, None, &session).unwrap();
    assert!(args.contains(&"-epicdeploymentid=abc".into()));
    game.launch_command = "\"sem fim".into();
    assert!(arguments(&game, None, &session).is_err());
}

#[test]
fn finds_executable_ignoring_case_but_not_outside() {
    let root = TempDir::new().unwrap();
    let mut game = game(root.path().join("Jogo"));
    fs::create_dir_all(game.path.join("bin")).unwrap();
    fs::write(game.path.join("bin/JOGO.EXE"), "").unwrap();
    fs::write(root.path().join("fora.exe"), "").unwrap();
    assert_eq!(executable(&game).unwrap(), game.path.join("bin/JOGO.EXE"));
    for bad in ["../fora.exe", "nada.exe", ""] {
        game.launch_exe = bad.into();
        assert!(executable(&game).is_err(), "{bad:?}");
    }
}

#[test]
fn accounts_have_separate_saves_and_game_opens_once() {
    let root = TempDir::new().unwrap();
    let game = game(root.path().join("Jogo"));
    let open = |app: &str, (id, name): (&str, &str)| {
        Prefix::open(&game, app, name, Home::own(&game, app, id)?)
    };
    let first = open("App", ("A", "Ana")).unwrap();
    let first_path = first.path().to_owned();
    let error = open("App", ("B", "Bia")).err().unwrap();
    assert!(error.to_string().contains("Ana"), "{error}");
    drop(first);
    let second = open("App", ("B", "Bia")).unwrap();
    assert_ne!(second.path(), first_path);
    assert!(!second.path().starts_with(&game.path));
    assert!(open("../x", ("A", "Ana")).is_err());
    assert!(open("App", ("../x", "Ana")).is_err());
}

#[tokio::test]
async fn uses_the_official_home_only_for_its_own_accounts() {
    let data = TempDir::new().unwrap();
    let official = data.path().join("com.epicgames.eglv2");
    let runtime = official.join("compat/runtime/GE-Proton1");
    let home = official.join("compat/compatdata/App");
    fs::create_dir_all(runtime.join("files/bin")).unwrap();
    fs::create_dir_all(home.join("pfx")).unwrap();
    fs::create_dir_all(official.join("settings/account/A")).unwrap();
    let mut game = game(data.path().join("Jogo"));
    let find = |game: &Installed, account| Home::find(game, "App", account, data.path()).unwrap();

    game.official = true;
    assert!(!find(&game, "A").is_official(), "ainda não foi preparado");
    fs::write(home.join("pfx/system.reg"), "").unwrap();
    assert!(find(&game, "A").is_official());
    assert!(!find(&game, "B").is_official(), "misturaria os saves");
    game.official = false;
    assert!(!find(&game, "A").is_official());

    // O Proton é o que o launcher oficial usou por último neste jogo.
    game.official = true;
    let found = find(&game, "A");
    assert_eq!(found.proton(), None);
    let config = format!(
        "1\n{0}/files/share/fonts/\n{0}/files/lib/\n",
        runtime.display()
    );
    fs::write(home.join("config_info"), config).unwrap();
    let script = |path: PathBuf, text: &str| {
        fs::write(&path, text).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    };
    let out = data.path().join("saida");
    script(
        runtime.join("proton"),
        &format!(
            "#!/bin/sh\necho \"$STEAM_COMPAT_DATA_PATH|$*\" > '{}'\n",
            out.display()
        ),
    );
    script(
        runtime.join("files/bin/wineserver"),
        &format!(
            "#!/bin/sh\necho \"$WINEPREFIX|$*\" >> '{}'\n",
            out.display()
        ),
    );
    assert_eq!(found.proton().unwrap().name, "GE-Proton1");

    let proton = found.proton().unwrap();
    let prefix = Prefix::open(&game, "App", "Ana", found).unwrap();
    assert!(prefix.is_ready());
    let exe = data.path().join("jogo.exe");
    let log = data.path().join("log");
    prefix
        .run(Some(&proton.path), &log, &exe, &["-x".into()], None)
        .await
        .unwrap();
    let home = home.display();
    assert_eq!(
        fs::read_to_string(&out).unwrap(),
        format!(
            "{home}|waitforexitandrun {} -x\n{home}/pfx|-w\n",
            exe.display()
        )
    );
}

#[test]
fn notices_a_game_opened_by_someone_else() {
    let root = TempDir::new().unwrap();
    let game = game(root.path().join("Jogo"));
    let home = || Home::own(&game, "App", "A").unwrap();
    let dir = home().path().to_owned();
    let mut other = std::process::Command::new("sleep")
        .arg("30")
        .env("STEAM_COMPAT_DATA_PATH", &dir)
        .spawn()
        .unwrap();
    let error = Prefix::open(&game, "App", "Ana", home()).err();
    other.kill().unwrap();
    other.wait().unwrap();
    assert!(error.unwrap().to_string().contains("já está aberto"));
    assert!(Prefix::open(&game, "App", "Ana", home()).is_ok());
}

#[test]
fn recommends_ge_then_newest_proton() {
    let root = TempDir::new().unwrap();
    for name in [
        "Proton 9.0",
        "Proton 11.0",
        "GE-Proton10-4",
        "GE-Proton10-34",
        "Vazio",
    ] {
        fs::create_dir_all(root.path().join(name)).unwrap();
        if name != "Vazio" {
            fs::write(root.path().join(name).join("proton"), "").unwrap();
        }
    }
    let folder = root.path().to_owned();
    let names: Vec<String> = proton::scan(&[folder.clone(), folder])
        .into_iter()
        .map(|proton| proton.name)
        .collect();
    assert_eq!(
        names,
        [
            "GE-Proton10-34",
            "GE-Proton10-4",
            "Proton 11.0",
            "Proton 9.0"
        ]
    );
}

#[tokio::test]
async fn asks_for_ownership_token_only_when_needed() {
    let item = |attributes| -> CatalogItem {
        serde_json::from_value(
            json!({"id": "i", "title": "t", "namespace": "n", "customAttributes": attributes}),
        )
        .unwrap()
    };
    assert!(item(json!({"OwnershipToken": {"value": "true"}})).needs_ownership_token());
    let other = item(json!({"AdditionalCommandline": {"value": "-a"}}));
    assert!(!other.needs_ownership_token());
    assert_eq!(other.extra_command(), Some("-a"));

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(
            "/ecommerceintegration/api/public/platforms/EPIC/identities/id/ownershipToken",
        ))
        .and(header("authorization", "Bearer segredo"))
        .and(body_string_contains("nsCatalogItemId=ns%3Acat"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes("posse"))
        .mount(&server)
        .await;
    let http = reqwest::Client::new();
    let token = ownership::fetch_token(&http, "segredo", &server.uri(), "id", "ns", "cat").await;
    assert_eq!(token.unwrap(), b"posse");
}

#[test]
fn removing_the_saves_does_not_follow_links() {
    let root = TempDir::new().unwrap();
    let game = game(root.path().join("Jogo"));
    let outside = root.path().join("meus arquivos");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("foto"), "").unwrap();
    let prefix = Prefix::open(&game, "App", "Ana", Home::own(&game, "App", "A").unwrap()).unwrap();
    let drives = prefix.path().join("dosdevices");
    fs::create_dir(&drives).unwrap();
    std::os::unix::fs::symlink(&outside, drives.join("z:")).unwrap();
    let path = prefix.path();
    drop(prefix);
    remove_homes(&game, "App").unwrap();
    assert!(!path.exists());
    assert!(outside.join("foto").exists());
    remove_homes(&game, "App").unwrap();
    assert!(remove_homes(&game, "..").is_err());
}
