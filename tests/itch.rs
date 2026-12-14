use std::{fs, io::Write, path::Path};

use epic_rs::{
    api::http_client,
    download::install::{self, Options, STAGED, Source, verify},
    itch::{
        accounts::Accounts,
        api::{self, Upload},
        package::{self, programs},
    },
    manifest::{
        Manifest,
        package::{About, about, build},
    },
};
use serde_json::{Value, json};
use wiremock::{
    Mock, MockServer, Request, ResponseTemplate,
    matchers::{header, method, path, query_param},
};

const KEY: &str = "chave-falsa";

async fn serve(server: &MockServer, at: &str, body: Value) {
    Mock::given(method("GET"))
        .and(path(at))
        .and(header("authorization", "Bearer chave-falsa"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

fn zip(files: &[(&str, &[u8], u32)]) -> Vec<u8> {
    let mut archive = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, content, mode) in files {
        let options = zip::write::SimpleFileOptions::default().unix_permissions(*mode);
        archive.start_file(*name, options).unwrap();
        archive.write_all(content).unwrap();
    }
    archive.finish().unwrap().into_inner()
}

fn upload(size: usize) -> Upload {
    Upload {
        id: 7,
        name: "jogo.zip".into(),
        size: size as u64,
        systems: api::Systems::default(),
        demo: false,
        external: false,
        revision: "b1".into(),
        version: "1.0".into(),
    }
}

/// Abre um pacote de mentira. Devolve os nomes dos arquivos.
fn open(control: &Path, name: &str, bytes: &[u8]) -> anyhow::Result<Vec<package::Item>> {
    fs::write(control.join(package::PACKAGE), bytes).unwrap();
    package::open(control, name)
}

#[tokio::test]
async fn library_keeps_only_games_that_run_here() {
    let server = MockServer::start().await;
    let game = |id: u64, kind: &str, platforms: Value| {
        json!({ "id": id + 100, "game": {
            "id": id, "title": format!(" Jogo {id} "), "classification": kind,
            "cover_url": "https://img.itch.zone/a.gif",
            "still_cover_url": "https://img.itch.zone/a.png", "platforms": platforms } })
    };
    let first = json!({ "owned_keys": [
        game(1, "game", json!({ "windows": "all" })),
        game(2, "soundtrack", json!({ "windows": "all" })),
        game(3, "game", json!([])),
        { "id": 104, "game": { "id": 4, "title": "Jogo 4", "traits": ["p_windows"] } },
    ] });
    for (page, body) in [("1", first), ("2", json!({ "owned_keys": {} }))] {
        Mock::given(path("/profile/owned-keys"))
            .and(query_param("page", page))
            .and(header("authorization", "Bearer chave-falsa"))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&server)
            .await;
    }
    let games = api::owned(&http_client().unwrap(), &server.uri(), KEY)
        .await
        .unwrap();
    let ids: Vec<(u64, u64)> = games.iter().map(|game| (game.id, game.key)).collect();
    assert_eq!(ids, [(1, 101), (4, 104)]);

    let entries = api::entries(vec![
        ("itch-9".into(), games.clone()),
        ("itch-8".into(), vec![games[0].clone()]),
    ]);
    assert_eq!(entries[0].app_name, "itch-1");
    assert_eq!(entries[0].title, "Jogo 1");
    assert_eq!(entries[0].owners.len(), 2);
    let image = entries[0].wide_image.as_deref();
    assert_eq!(image, Some("https://img.itch.zone/a.png"));
}

#[tokio::test]
async fn account_is_checked_before_being_saved() {
    let server = MockServer::start().await;
    serve(
        &server,
        "/profile",
        json!({ "user": { "id": 42, "username": "ana", "display_name": "Ana" } }),
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let accounts = Accounts::with_server(dir.path(), &server.uri());
    assert!(accounts.add("").await.is_err());
    assert!(accounts.add("errada").await.is_err());
    assert!(accounts.ids().unwrap().is_empty());

    let id = accounts.add(" chave-falsa\n").await.unwrap();
    assert_eq!(id, "itch-42");
    assert_eq!(accounts.ids().unwrap(), ["itch-42"]);
    assert_eq!(accounts.name(&id).unwrap(), "Ana");
    assert_eq!(accounts.key(&id).unwrap(), KEY);
    assert!(accounts.key("itch-../oauth").is_err());
    accounts.remove(&id).unwrap();
    assert!(accounts.ids().unwrap().is_empty());
}

#[tokio::test]
async fn uploads_say_system_and_version() {
    let server = MockServer::start().await;
    serve(
        &server,
        "/games/1/uploads",
        json!({ "uploads": [
            { "id": 5, "filename": "a.zip", "display_name": "", "size": 10, "type": "default",
              "storage": "build", "platforms": { "linux": "amd64" },
              "build": { "id": 77, "version": 3, "user_version": "1.2" } },
            { "id": 6, "filename": "b.zip", "display_name": "Para Windows", "size": 20,
              "type": "default", "storage": "hosted", "traits": ["p_windows", "demo"],
              "updated_at": "2026-12-14T10:00:00Z" },
            { "id": 7, "filename": "trilha.zip", "type": "soundtrack" },
            { "id": 8, "filename": "c.zip", "storage": "external", "platforms": { "windows": "all" } },
        ] }),
    )
    .await;
    let game = api::Game {
        id: 1,
        title: "Jogo".into(),
        image: None,
        key: 9,
        systems: api::Systems::default(),
    };
    let found = api::uploads(&http_client().unwrap(), &server.uri(), KEY, &game)
        .await
        .unwrap();
    assert_eq!(found.len(), 3);
    assert_eq!(
        (found[0].revision.as_str(), found[0].version.as_str()),
        ("b77", "1.2")
    );
    assert!(found[0].systems.linux && !found[0].systems.windows);
    assert_eq!(found[1].name, "Para Windows");
    assert_eq!(found[1].version, "2026-12-14");
    assert!(found[1].demo && found[1].systems.windows);
    assert!(found[2].external);
}

#[tokio::test]
async fn interrupted_download_continues_without_leaking_the_key() {
    let (shop, files) = (MockServer::start().await, MockServer::start().await);
    let content: Vec<u8> = (0..200_000_u32).flat_map(u32::to_le_bytes).collect();
    Mock::given(path("/uploads/7/download"))
        .and(header("authorization", "Bearer chave-falsa"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("location", format!("{}/arquivo", files.uri()).as_str()),
        )
        .mount(&shop)
        .await;
    let body = content.clone();
    Mock::given(path("/arquivo"))
        .respond_with(move |request: &Request| {
            assert!(!request.headers.contains_key("authorization"));
            let range = request.headers.get("range").map(|range| {
                let start = range.to_str().unwrap();
                let start = start.strip_prefix("bytes=").unwrap();
                start.strip_suffix('-').unwrap().parse::<usize>().unwrap()
            });
            match range {
                Some(start) => ResponseTemplate::new(206).set_body_bytes(&body[start..]),
                None => ResponseTemplate::new(200).set_body_bytes(body.clone()),
            }
        })
        .mount(&files)
        .await;

    let dir = tempfile::tempdir().unwrap();
    let (http, upload) = (http_client().unwrap(), upload(content.len()));
    let url = format!("{}/uploads/7/download", shop.uri());
    let get = || package::download(&http, &url, KEY, &upload, dir.path(), &|_| {});
    get().await.unwrap();
    let saved = dir.path().join(package::PACKAGE);
    assert_eq!(fs::read(&saved).unwrap(), content);
    assert_eq!(package::started(dir.path()), Some(7));

    fs::write(&saved, &content[..123_456]).unwrap();
    get().await.unwrap();
    assert_eq!(fs::read(&saved).unwrap(), content);
    let last = files.received_requests().await.unwrap().pop().unwrap();
    assert_eq!(last.headers["range"], "bytes=123456-");

    // Completo: não pede de novo. De outra versão: começa do zero.
    get().await.unwrap();
    assert_eq!(files.received_requests().await.unwrap().len(), 2);
    let newer = Upload {
        revision: "b2".into(),
        ..upload.clone()
    };
    package::download(&http, &url, KEY, &newer, dir.path(), &|_| {})
        .await
        .unwrap();
    let last = files.received_requests().await.unwrap().pop().unwrap();
    assert!(!last.headers.contains_key("range"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_package_installs_updates_and_is_verified() {
    let dir = tempfile::tempdir().unwrap();
    let game = dir.path().join("Jogo");
    let place = install::Place::from(&game);
    let http = http_client().unwrap();
    let big = vec![9; 5 * 1024 * 1024];
    let put = async |revision: &str, files: &[(&str, &[u8], u32)]| -> Manifest {
        let control = place.prepare().unwrap();
        let items = open(control, "jogo.zip", &zip(files)).unwrap();
        let list: Vec<(String, bool)> = items
            .iter()
            .map(|item| (item.path.clone(), item.is_program()))
            .collect();
        let info = About {
            upload: 7,
            revision: revision.into(),
            version: "1".into(),
            launch_exe: "jogo.exe".into(),
        };
        let bytes = build(&control.join(STAGED), info, &list).unwrap();
        let manifest = Manifest::parse(&bytes).unwrap();
        let source = Source {
            http: &http,
            servers: &[],
            addon_servers: &[],
            manifest: &manifest,
            manifest_bytes: &bytes,
        };
        install::install(source, &place, &Options::default(), &|_| {})
            .await
            .unwrap();
        package::clear(control).unwrap();
        manifest
    };
    let first = put(
        "b1",
        &[
            ("jogo.exe", b"MZ um", 0o644),
            ("dados/grande.bin", &big, 0o644),
            ("velho.txt", b"sai", 0o644),
            ("vazio", b"", 0o644),
        ],
    )
    .await;
    assert_eq!(first.launch_exe, "jogo.exe");
    assert_eq!(fs::read(game.join("dados/grande.bin")).unwrap(), big);
    assert!(verify(&place, &first, &|_| {}).unwrap().is_empty());

    fs::write(game.join("save.dat"), "da pessoa").unwrap();
    let second = put(
        "b2",
        &[
            ("jogo.exe", b"MZ dois", 0o644),
            ("dados/grande.bin", &big, 0o644),
        ],
    )
    .await;
    assert_eq!(fs::read(game.join("jogo.exe")).unwrap(), b"MZ dois");
    assert!(!game.join("velho.txt").exists());
    assert!(game.join("save.dat").exists());
    assert!(verify(&place, &second, &|_| {}).unwrap().is_empty());
    let saved = install::installed_manifest(&place).unwrap().unwrap();
    assert_eq!(about(&saved).unwrap().revision, "b2");
    // Nada do pacote fica ocupando o disco.
    let control = place.prepare().unwrap();
    assert!(!control.join(STAGED).exists() && !control.join(package::PACKAGE).exists());
}

#[test]
fn packages_cannot_write_outside_the_folder() {
    let dir = tempfile::tempdir().unwrap();
    let error = open(dir.path(), "a.zip", &zip(&[("../fora.txt", b"x", 0o644)]));
    assert!(error.is_err());
    assert!(!dir.path().join("fora.txt").exists());

    for target in ["/etc/passwd", "../../fora"] {
        let mut archive = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_ustar();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_size(0);
        archive
            .append_link(&mut header, "dados/atalho", target)
            .unwrap();
        let bytes = archive.into_inner().unwrap();
        assert!(open(dir.path(), "a.tar", &bytes).is_err(), "{target}");
    }
    assert!(open(dir.path(), "a.rar", b"Rar!\x1a\x07").is_err());
}

#[test]
fn links_become_copies() {
    let dir = tempfile::tempdir().unwrap();
    let mut archive = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::default(),
    ));
    let mut link = tar::Header::new_gnu();
    link.set_entry_type(tar::EntryType::Symlink);
    link.set_size(0);
    archive
        .append_link(&mut link, "./lib/a.so", "a.so.1")
        .unwrap();
    let mut file = tar::Header::new_gnu();
    file.set_size(5);
    file.set_mode(0o755);
    archive
        .append_data(&mut file, "./lib/a.so.1", &b"\x7fELF1"[..])
        .unwrap();
    let bytes = archive.into_inner().unwrap().finish().unwrap();
    let items = open(dir.path(), "a.tar.gz", &bytes).unwrap();
    assert_eq!(items.len(), 2);
    let copy = dir.path().join(STAGED).join("lib/a.so");
    assert!(fs::symlink_metadata(&copy).unwrap().is_file());
    assert_eq!(fs::read(copy).unwrap(), b"\x7fELF1");
}

#[test]
fn the_game_is_told_from_its_helpers() {
    let dir = tempfile::tempdir().unwrap();
    let names = |files: &[(&str, &[u8], u32)], linux: bool| -> Vec<String> {
        let items = open(dir.path(), "a.zip", &zip(files)).unwrap();
        let found = programs(&items, linux);
        found.iter().map(|item| item.path.clone()).collect()
    };
    let unity: &[(&str, &[u8], u32)] = &[
        ("Jogo/Jogo.exe", b"MZ", 0o644),
        ("Jogo/UnityCrashHandler64.exe", b"MZ", 0o644),
        ("Jogo/UnityPlayer.dll", b"MZ", 0o644),
        ("Jogo/Jogo_Data/ferramenta.exe", b"MZ", 0o644),
        ("Jogo/leia.txt", b"oi", 0o644),
    ];
    assert_eq!(names(unity, true), ["Jogo/Jogo.exe"]);
    let both: &[(&str, &[u8], u32)] = &[
        ("jogo.exe", b"MZ", 0o644),
        ("jogo.sh", b"#!/bin/sh", 0o755),
        ("ajuda.py", b"#!/usr/bin/python", 0o755),
        ("lib/jogo.x86_64", b"\x7fELF", 0o755),
        ("libsteam.so.1", b"\x7fELF", 0o755),
    ];
    assert_eq!(names(both, true), ["jogo.sh"]);
    assert_eq!(names(both, false), ["jogo.exe"]);

    // O próprio programa, sem pacote.
    let items = open(dir.path(), "Meu Jogo", b"MZ programa").unwrap();
    assert_eq!(items[0].path, "Meu Jogo.exe");
}
