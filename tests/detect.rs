use std::{fs, path::Path};

use epic_rs::detect::{adopt, identify, official_items, official_journal, scan};
use serde_json::json;
use tempfile::TempDir;

fn manifest(app: &str) -> Vec<u8> {
    json!({
        "ManifestFileVersion": "013000000000",
        "AppNameString": app,
        "BuildVersionString": "1.2",
        "LaunchExeString": "Bin/Jogo.exe",
        "LaunchCommand": "",
        "FileManifestList": [],
        "ChunkHashList": {}, "ChunkShaList": {}, "DataGroupList": {}, "ChunkFilesizeList": {}
    })
    .to_string()
    .into_bytes()
}

fn game(dir: &Path, app: &str) {
    fs::create_dir_all(dir.join(".egstore")).unwrap();
    fs::create_dir_all(dir.join("Bin")).unwrap();
    fs::write(dir.join("Bin/Jogo.exe"), "").unwrap();
    fs::write(dir.join(".egstore/ABC.manifest"), manifest(app)).unwrap();
}

#[test]
fn official_journal_uses_the_last_line_of_each_install() {
    let data = TempDir::new().unwrap();
    assert!(official_journal(data.path()).is_none());
    let (ready, pending) = (data.path().join("pronto"), data.path().join("baixando"));
    game(&ready, "A");
    game(&pending, "B");
    let line = |id: &str, app: &str, dir: &Path, complete: bool, version: &str| {
        json!({"installationId": id, "artifactId": app, "dir": dir, "complete": complete,
               "version": version, "launchExecutable": "x.exe",
               "sidecar": {"revision": 1, "deploymentId": "d"}})
        .to_string()
    };
    let gone = data.path().join("apagado");
    let journal = [
        json!({"version": 1, "entries": 3}).to_string(),
        line("1", "A", &ready, false, ""),
        line("1", "A", &ready, true, "7"),
        line("2", "B", &pending, false, ""),
        line("3", "C", &gone, true, "1"),
        r#"{"installationId":"1","comp"#.into(),
    ]
    .join("\n");
    let dir = data.path().join("com.epicgames.eglv2");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("installations.jsonl"), journal).unwrap();

    let found = official_journal(data.path()).unwrap();
    assert_eq!(found.games.keys().collect::<Vec<_>>(), ["A"]);
    assert_eq!(found.games["A"].version, "7");
    assert!(found.games["A"].official);
    assert_eq!(found.games["A"].deployment_id.as_deref(), Some("d"));
    assert!(found.dirs.contains(&pending));
}

#[test]
fn finds_identifies_and_adopts_a_folder() {
    let root = TempDir::new().unwrap();
    let dir = root.path().join("jogos/Meu Jogo");
    game(&dir, "App");
    game(&root.path().join(".oculta/x"), "Outro");
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.path(), root.path().join("volta")).unwrap();
    assert_eq!(scan(root.path(), 4), std::slice::from_ref(&dir));
    assert!(scan(root.path(), 1).is_empty());

    let (app, found, bytes) = identify(&dir).unwrap();
    assert_eq!((app.as_str(), found.version.as_str()), ("App", "1.2"));
    // Olhar não altera nada.
    assert!(!dir.join(".epic-rs").exists());
    adopt(&dir, &bytes).unwrap();
    fs::remove_dir_all(dir.join(".egstore")).unwrap();
    assert_eq!(identify(&dir).unwrap().0, "App");

    fs::remove_file(dir.join("Bin/Jogo.exe")).unwrap();
    assert!(identify(&dir).is_err(), "sem o programa não está instalado");
}

#[test]
fn official_items_are_read_one_by_one() {
    let data = TempDir::new().unwrap();
    assert!(official_items(data.path()).is_none());
    let items = data.path().join("Epic/EpicGamesLauncher/Data/Manifests");
    fs::create_dir_all(&items).unwrap();
    let dir = data.path().join("Meu Jogo");
    game(&dir, "A");
    let item = |app: &str, incomplete: bool| {
        json!({"FormatVersion": 0, "AppName": app, "MainGameAppName": "A",
               "bIsIncompleteInstall": incomplete, "DisplayName": "Meu Jogo",
               "AppVersionString": "7", "InstallLocation": dir,
               "LaunchExecutable": "Bin/Jogo.exe", "LaunchCommand": "-x"})
        .to_string()
    };
    fs::write(items.join("1.item"), item("A", false)).unwrap();
    fs::write(items.join("2.item"), item("DLC", false)).unwrap();
    fs::write(items.join("3.item"), "{pela metade").unwrap();
    let found = official_items(data.path()).unwrap();
    assert_eq!(found.games.keys().collect::<Vec<_>>(), ["A"]);
    let found = &found.games["A"];
    assert_eq!(
        (found.title.as_str(), found.version.as_str()),
        ("Meu Jogo", "7")
    );
    assert!(found.official && found.complete);

    fs::write(items.join("1.item"), item("A", true)).unwrap();
    assert!(official_items(data.path()).unwrap().games.is_empty());
}
