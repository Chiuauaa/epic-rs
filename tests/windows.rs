//! O que só existe no Windows. Usa as pastas reais do usuário, em nomes próprios.
#![cfg(windows)]

use std::{fs, path::PathBuf, time::Duration};

use epic_rs::{
    installed::Installed,
    launch::{Home, Prefix, Session, arguments, remove_homes},
    manifest::Manifest,
    saves::{Rules, Saves, resolve_folder},
    sys::{self, UserFolder},
};
use serde_json::json;
use tempfile::TempDir;

fn game(path: PathBuf) -> Installed {
    Installed {
        title: "Jogo".into(),
        version: "1".into(),
        path,
        launch_exe: "jogo.exe".into(),
        launch_command: String::new(),
        complete: true,
        official: false,
        deployment_id: None,
        addon_of: None,
    }
}

#[test]
fn finds_the_real_save_folders() {
    let root = TempDir::new().unwrap();
    let resolve = |template| resolve_folder(template, root.path(), root.path(), "id1");
    let local = sys::user_folder(UserFolder::LocalAppData).unwrap();
    let documents = sys::user_folder(UserFolder::Documents).unwrap();
    assert_eq!(
        resolve("{AppData}/../LocalLow/T/{EpicID}/").unwrap(),
        local.parent().unwrap().join("LocalLow/T/id1")
    );
    assert_eq!(resolve("{AppData}/T").unwrap(), local.join("T"));
    assert_eq!(resolve("{UserDir}/T").unwrap(), documents.join("T"));
    for bad in [
        "{AppData}/",
        "{UserDir}/../x/../..",
        "{UserDir}/C:/x",
        "{UserDir}/nul/x",
        "{InstallDir}/a./x",
    ] {
        assert!(resolve(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn only_paths_without_the_account_are_shared() {
    let root = TempDir::new().unwrap();
    for (template, shared) in [("{InstallDir}/S", true), ("{InstallDir}/S/{EpicID}", false)] {
        let rules = Rules {
            folder: template.into(),
            include: String::new(),
            exclude: String::new(),
            mac_folder: String::new(),
            max_size_mb: None,
        };
        let own = root.path().join("App/conta");
        fs::create_dir_all(&own).unwrap();
        let saves = Saves::new(rules, &own, root.path(), "conta").unwrap();
        saves.activate().unwrap();
        assert_eq!(root.path().join("App/dono.json").exists(), shared);
        let _ = fs::remove_file(root.path().join("App/dono.json"));
    }
}

#[test]
fn names_windows_would_change_are_refused() {
    let parse = |name: &str| {
        Manifest::parse(
            json!({
                "ManifestFileVersion": "013000000000", "AppNameString": "a",
                "BuildVersionString": "1", "LaunchExeString": "", "LaunchCommand": "",
                "FileManifestList": [{"Filename": name, "FileHash": "000".repeat(20),
                                      "FileChunkParts": []}],
                "ChunkHashList": {}, "ChunkShaList": {}, "DataGroupList": {},
                "ChunkFilesizeList": {}
            })
            .to_string()
            .as_bytes(),
        )
    };
    assert!(parse("Bin/jogo.exe").is_ok());
    for bad in ["Bin/nul.txt", "a./b", "a /b", "Bin/COM1", "a?", "a:b"] {
        assert!(parse(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn secrets_survive_a_round_trip() {
    let sealed = sys::seal(b"segredo".to_vec()).unwrap();
    assert!(!sealed.windows(7).any(|part| part == b"segredo"));
    assert_eq!(sys::unseal(sealed).unwrap(), b"segredo");
    assert!(sys::unseal(b"lixo".to_vec()).is_err());
}

#[tokio::test]
async fn opens_waits_for_the_children_and_opens_once() {
    let root = TempDir::new().unwrap();
    let game = game(root.path().join("Jogo"));
    fs::create_dir(&game.path).unwrap();
    let app = "TesteDoEpicRs";
    let home = |account| Home::own(&game, app, account).unwrap();
    let prefix = Prefix::open(&game, app, "Ana", home("A")).unwrap();
    let error = Prefix::open(&game, app, "Bia", home("B")).err().unwrap();
    assert!(
        error.to_string().contains("aberto com a conta Ana"),
        "{error}"
    );

    let token = prefix.save_ownership_token(b"posse").unwrap();
    let session = Session {
        app_name: app,
        namespace: "ns",
        account_id: "id",
        account_name: "Ana",
        exchange_code: "codigo",
        ownership_token: Some(&token),
    };
    let args = arguments(&game, None, &session).unwrap();
    let ovt = format!("-epicovt={}", token.display());
    assert!(args.contains(&ovt.into()));

    // O primeiro programa sai logo; o que ele abriu ainda leva um tempo.
    let _ = fs::remove_file(mark());
    let me = std::env::current_exe().unwrap();
    let mut args: Vec<_> = ["/c", "start", "/b"].map(Into::into).to_vec();
    args.push(me.into());
    args.extend(["--ignored", "--exact", "slow_child"].map(Into::into));
    let exe = PathBuf::from(std::env::var_os("ComSpec").unwrap());
    let log = root.path().join("log");
    prefix
        .run(Some(root.path()), &log, &exe, &args, None)
        .await
        .unwrap();
    assert!(mark().exists(), "voltou antes de tudo fechar");

    drop(prefix);
    drop(Prefix::open(&game, app, "Bia", home("B")).unwrap());
    remove_homes(&game, app).unwrap();
    assert!(!token.exists());
}

#[test]
fn notices_a_game_opened_by_someone_else() {
    let root = TempDir::new().unwrap();
    let game = game(root.path().join("Jogo"));
    fs::create_dir(&game.path).unwrap();
    let exe = game.path.join("jogo.exe");
    fs::copy(std::env::var_os("ComSpec").unwrap(), &exe).unwrap();
    let mut other = std::process::Command::new(&exe)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let open = || {
        Prefix::open(
            &game,
            "TesteAberto",
            "Ana",
            Home::own(&game, "TesteAberto", "A")?,
        )
    };
    let error = open().err();
    other.kill().unwrap();
    other.wait().unwrap();
    assert!(error.unwrap().to_string().contains("já está aberto"));
    assert!(open().is_ok());
    remove_homes(&game, "TesteAberto").unwrap();
}

fn mark() -> PathBuf {
    std::env::temp_dir().join("epic-rs-teste-fim")
}

#[test]
#[ignore = "é o programa que o teste de abertura executa"]
fn slow_child() {
    std::thread::sleep(Duration::from_secs(3));
    fs::write(mark(), "").unwrap();
}
