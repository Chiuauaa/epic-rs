use std::{collections::HashSet, io::Write};

use chrono::{Duration, Utc};
use epic_rs::{
    api::http_client,
    download::install::{Options, Source, install, verify},
    gog::{
        account::{self, Credentials, code_from},
        accounts::Accounts,
        achievements,
        build::{self, Check},
        download::{self, Links},
        library, release,
    },
    manifest::{
        Manifest, Store,
        gog::{About, join},
    },
};
use flate2::{Compression, write::ZlibEncoder};
use md5::Digest;
use serde_json::{Value, json};
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{header, path, query_param},
};

const ONE: &str = "b50aef77aa23d25f594765f9f1f8a4e7";
const TWO: &str = "c0a3139933debceb7933b4ee1083b930";
const LIST: &str = "648bc1b4af3c7bcf1c38fb781d142e73";

fn credentials() -> Credentials {
    serde_json::from_value(json!({"client_id": "id-falso", "client_secret": "segredo-falso"}))
        .unwrap()
}

fn zlib(value: &Value) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(value.to_string().as_bytes()).unwrap();
    encoder.finish().unwrap()
}

async fn serve(server: &MockServer, at: &str, body: Vec<u8>) {
    Mock::given(path(at))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(body))
        .mount(server)
        .await;
}

#[test]
fn the_code_only_comes_from_the_page_of_gog() {
    let code = code_from("https://embed.gog.com/on_login_success?origin=client&code=abc");
    assert_eq!(code.as_deref(), Some("abc"));
    for other in [
        "https://embed.gog.com/on_login_success?origin=client",
        "https://embed.gog.com/on_login_success?code=",
        "https://embed.gog.com/outra?code=abc",
        "http://embed.gog.com/on_login_success?code=abc",
        "https://exemplo.com/on_login_success?code=abc",
        "abc",
    ] {
        assert_eq!(code_from(other), None, "{other}");
    }
}

#[tokio::test]
async fn signs_in_without_showing_secrets_when_it_fails() {
    let server = MockServer::start().await;
    Mock::given(path("/token"))
        .and(query_param("grant_type", "authorization_code"))
        .and(query_param("code", "bom"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "user_id": "1", "access_token": "acesso-falso",
            "refresh_token": "renova-falso", "expires_in": 3600,
        })))
        .mount(&server)
        .await;
    Mock::given(path("/token"))
        .respond_with(ResponseTemplate::new(400))
        .with_priority(9)
        .mount(&server)
        .await;
    let http = http_client().unwrap();
    let token = account::sign_in(&http, &server.uri(), &credentials(), "bom")
        .await
        .unwrap();
    assert!(token.is_fresh(Utc::now()));
    assert!(!token.is_fresh(Utc::now() + Duration::minutes(56)));
    assert!(!format!("{token:?}").contains("falso"));

    // Recusado pela GOG, e depois sem ninguém do outro lado.
    for base in [server.uri(), "http://127.0.0.1:1".into()] {
        let error = account::renew(&http, &base, &credentials(), "renova-falso")
            .await
            .unwrap_err();
        assert!(!format!("{error:#} {error:?}").contains("falso"));
    }
}

#[tokio::test]
async fn the_library_joins_pages_and_skips_movies() {
    let server = MockServer::start().await;
    for (page, id, title, is_game) in [("1", 10, " Jogo ", true), ("2", 11, "Filme", false)] {
        Mock::given(path("/account/getFilteredProducts"))
            .and(query_param("page", page))
            .and(header("authorization", "Bearer acesso"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "totalPages": 2,
                "products": [{
                    "id": id, "title": title, "isGame": is_game,
                    "image": "//images-2.gog.com/arte",
                    "worksOn": {"Windows": true, "Mac": true, "Linux": false},
                }],
            })))
            .mount(&server)
            .await;
    }
    let games = library::fetch(&http_client().unwrap(), &server.uri(), "acesso")
        .await
        .unwrap();
    assert_eq!(games.len(), 1);
    assert_eq!((games[0].id, games[0].title.as_str()), (10, "Jogo"));
    assert_eq!(
        games[0].image.as_deref(),
        Some("https://images-2.gog.com/arte")
    );
    assert!(games[0].windows && !games[0].linux);
}

#[tokio::test]
async fn finds_the_public_build_and_its_depots() {
    let server = MockServer::start().await;
    let build = |id: &str, branch: Value, generation: u8| {
        json!({
            "build_id": id, "version_name": "1.5", "branch": branch, "generation": generation,
            "link": format!("{}/meta", server.uri()),
        })
    };
    let builds = json!({"items": [
        build("teste", json!("beta"), 2),
        build("certa", Value::Null, 2),
        build("velha", Value::Null, 1),
    ]});
    serve(
        &server,
        "/products/7/os/windows/builds",
        builds.to_string().into_bytes(),
    )
    .await;
    let depot = |product: &str, languages: &[&str], bits: Value| {
        json!({
            "manifest": LIST, "productId": product, "languages": languages,
            "osBitness": bits, "size": 10, "compressedSize": 5,
        })
    };
    let meta = json!({
        "buildId": "certa", "baseProductId": "7", "installDirectory": "Jogo",
        "depots": [
            depot("7", &["*"], Value::Null),
            depot("7", &["en-US"], Value::Null),
            depot("7", &["pt-BR"], json!(["64"])),
            depot("7", &["pt-BR"], json!(["32"])),
            depot("8", &["*"], Value::Null),
        ],
    });
    serve(&server, "/meta", zlib(&meta)).await;

    let http = http_client().unwrap();
    let build = build::latest(&http, &server.uri(), 7)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(build.build_id, "certa");
    let meta = build::meta(&http, &build).await.unwrap();
    assert_eq!(meta.languages(), ["en-US", "pt-BR"]);
    assert_eq!(meta.depots_for("pt-BR", &HashSet::new()).len(), 2);
    let owned = HashSet::from(["8".to_owned()]);
    assert_eq!(meta.depots_for("pt-BR", &owned).len(), 3);
}

#[tokio::test]
async fn every_file_must_say_how_to_be_checked() {
    let chunk =
        |md5: &str| json!({"md5": md5, "size": 10, "compressedMd5": TWO, "compressedSize": 8});
    let file = |path: &str, chunks: Vec<Value>| json!({"type": "DepotFile", "path": path, "chunks": chunks});
    let mut large = file("dados\\grande.bin", vec![chunk(ONE), chunk(TWO)]);
    let unchecked = large.clone();
    large["sha256"] = json!("ab".repeat(32));
    let good = vec![
        json!({"type": "DepotDirectory", "path": "dados"}),
        file("jogo.exe", vec![chunk(ONE)]),
        large,
        file("vazio", vec![]),
    ];

    let depot: build::Depot = serde_json::from_value(json!({
        "manifest": LIST, "productId": "7", "languages": ["*"], "size": 1, "compressedSize": 1,
    }))
    .unwrap();
    let at = format!("/content-system/v2/meta/{}", build::folded(LIST));
    let http = http_client().unwrap();

    let server = MockServer::start().await;
    serve(&server, &at, zlib(&json!({"depot": {"items": good}}))).await;
    let files = build::files(&http, &server.uri(), &depot).await.unwrap();
    let paths: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(paths, ["jogo.exe", "dados/grande.bin", "vazio"]);
    assert_eq!(files[0].check(), Some(Check::Md5(ONE)));
    assert!(matches!(files[1].check(), Some(Check::Sha256(_))));
    assert_eq!(
        (files[1].size(), files[2].check()),
        (20, Some(Check::Empty))
    );

    // Sem código do arquivo, ou com um nome de pedaço que não é um MD5.
    for bad in [unchecked, file("a", vec![chunk("../../etc/passwd")])] {
        let server = MockServer::start().await;
        serve(&server, &at, zlib(&json!({"depot": {"items": [bad]}}))).await;
        assert!(build::files(&http, &server.uri(), &depot).await.is_err());
    }
}

const PIECES: [&[u8]; 3] = [b"primeiro pedaco", b"segundo pedaco!", b"arquivo em ingles"];

fn md5_of(bytes: &[u8]) -> String {
    hex::encode(md5::Md5::digest(bytes))
}

fn squeeze(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

fn file(path: &str, pieces: &[&[u8]], extra: Value) -> build::File {
    let chunks = pieces.iter().map(|piece| {
        let small = squeeze(piece);
        json!({
            "md5": md5_of(piece), "size": piece.len(),
            "compressedMd5": md5_of(&small), "compressedSize": small.len(),
        })
    });
    let mut file = json!({"path": path, "chunks": chunks.collect::<Vec<_>>()});
    for (name, value) in extra.as_object().unwrap() {
        file[name] = value.clone();
    }
    serde_json::from_value(file).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_game_of_gog_goes_through_the_same_installer() {
    let whole = [PIECES[0], PIECES[1]].concat();
    let about = About {
        product: "7".into(),
        build: "certa".into(),
        ..About::default()
    };
    let bytes = join(
        about,
        [
            file(
                "Dados/grande.bin",
                &PIECES[..2],
                json!({"sha256": hex::encode(sha2::Sha256::digest(&whole))}),
            ),
            file("texto.txt", &PIECES[..1], json!({})),
            file("vazio", &[], json!({})),
            file("app/apoio.dll", &PIECES[..1], json!({"flags": ["support"]})),
            // O do idioma vem depois e troca o comum.
            file("Texto.txt", &PIECES[2..], json!({})),
        ],
    )
    .unwrap();
    let manifest = Manifest::parse(&bytes).unwrap();
    assert_eq!((manifest.store, manifest.files.len()), (Store::Gog, 3));
    assert_eq!(manifest.build_version, "certa");

    let server = MockServer::start().await;
    for piece in PIECES {
        let small = squeeze(piece);
        let at = format!("/{}", build::folded(&md5_of(&small)));
        Mock::given(path(at))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(small))
            .expect(1)
            .mount(&server)
            .await;
    }
    let root = tempfile::TempDir::new().unwrap();
    let dir = root.path().join("Jogo");
    let servers = [server.uri()];
    // A segunda vez não baixa nada: o servidor só aceita um pedido por pedaço.
    for _ in 0..2 {
        let source = Source {
            http: &http_client().unwrap(),
            servers: &servers,
            addon_servers: &[],
            manifest: &manifest,
            manifest_bytes: &bytes,
        };
        install(source, &dir, &Options::default(), &|_| {})
            .await
            .unwrap();
    }
    assert_eq!(std::fs::read(dir.join("Dados/grande.bin")).unwrap(), whole);
    assert_eq!(std::fs::read(dir.join("Texto.txt")).unwrap(), PIECES[2]);
    assert_eq!(std::fs::read(dir.join("vazio")).unwrap(), b"");
    assert!(verify(&dir, &manifest, &|_| {}).unwrap().is_empty());
    std::fs::write(dir.join("Texto.txt"), b"arquivo em INGLES").unwrap();
    assert_eq!(verify(&dir, &manifest, &|_| {}).unwrap().len(), 1);
}

#[test]
fn a_path_outside_the_game_is_refused() {
    let bytes = join(
        About::default(),
        [file("../fora.txt", &PIECES[..1], json!({}))],
    )
    .unwrap();
    assert!(Manifest::parse(&bytes).is_err());
}

/// O nome que a GOG dá, guardado, e o token renovado só quando precisa.
#[tokio::test]
async fn an_account_is_kept_and_renewed_once() {
    let server = MockServer::start().await;
    let token = |access: &str, refresh: &str, seconds: u32| {
        ResponseTemplate::new(200).set_body_json(json!({
            "user_id": "42", "access_token": access,
            "refresh_token": refresh, "expires_in": seconds,
        }))
    };
    // O primeiro já chega quase vencido.
    Mock::given(path("/token"))
        .and(query_param("code", "codigo"))
        .respond_with(token("a1", "r1", 60))
        .mount(&server)
        .await;
    Mock::given(path("/token"))
        .and(query_param("refresh_token", "r1"))
        .respond_with(token("a2", "r2", 3600))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/userData.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"username": "Pessoa"})))
        .mount(&server)
        .await;

    let root = tempfile::TempDir::new().unwrap();
    let accounts = Accounts::with_servers(root.path(), &server.uri(), &server.uri());
    assert!(accounts.login_url().is_err(), "ainda sem gog-oauth.json");
    std::fs::write(
        root.path().join("gog-oauth.json"),
        r#"{"client_id":"id-falso","client_secret":"segredo-falso"}"#,
    )
    .unwrap();
    assert!(accounts.login_url().is_ok());
    assert!(accounts.ids().unwrap().is_empty());

    let (id, _) = accounts.add("codigo").await.unwrap();
    assert_eq!(accounts.ids().unwrap(), ["gog-42"]);
    // Dois pedidos juntos: o segundo aproveita a renovação do primeiro.
    let (one, two) = tokio::join!(accounts.access_token(&id), accounts.access_token(&id));
    assert_eq!((one.unwrap().as_str(), two.unwrap().as_str()), ("a2", "a2"));
    assert_eq!(accounts.load(&id).unwrap().name.as_deref(), Some("Pessoa"));
    assert!(accounts.load("gog-../accounts/x").is_err());
    accounts.remove(&id).await.unwrap();
    assert!(accounts.ids().unwrap().is_empty());
}

#[tokio::test]
async fn games_of_two_accounts_become_one_entry_with_art() {
    let server = MockServer::start().await;
    Mock::given(path("/v2/games/1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"_links": {
            "boxArtImage": {"href": "https://images.gog-statics.com/capa.jpg"},
            "backgroundImage": {"href": "https://images.gog-statics.com/fundo.jpg"},
        }})))
        .expect(1)
        .mount(&server)
        .await;
    let game = |id, title: &str, windows| library::Game {
        id,
        title: title.into(),
        image: None,
        windows,
        linux: true,
    };
    let owned = vec![
        (
            "gog-10".to_owned(),
            vec![game(1, "Beta", true), game(3, "So Linux", false)],
        ),
        (
            "gog-20".to_owned(),
            vec![game(1, "Beta", true), game(2, "Alfa", true)],
        ),
    ];
    let http = http_client().unwrap();
    let first = library::entries(&http, &server.uri(), owned.clone(), &[]).await;
    let codes: Vec<&str> = first.iter().map(|game| game.app_name.as_str()).collect();
    assert_eq!(codes, ["gog-2", "gog-1"]);
    assert_eq!(
        first[0].tall_image, None,
        "sem imagem o jogo aparece mesmo assim"
    );
    assert_eq!(first[1].owners.len(), 2);
    assert!(first[1].tall_image.is_some() && first[1].wide_image.is_some());
    // Da segunda vez a capa já é conhecida: o servidor só aceita um pedido.
    let again = library::entries(&http, &server.uri(), owned, &first).await;
    assert_eq!(again[1].tall_image, first[1].tall_image);
}

/// A assinatura pode vir depois do caminho, e o reserva fica por último.
#[tokio::test]
async fn signed_servers_keep_the_place_of_the_piece() {
    let server = MockServer::start().await;
    let answer = json!({"product_id": 7, "type": "depot", "urls": [
        {"url_format": "{base_url}/token={token}{path}", "priority": 1, "fallback_only": true,
         "parameters": {"base_url": "https://b.exemplo", "path": "/store", "token": "t2"}},
        {"url_format": "{base_url}{path}?nva={expires_at}&token={token}", "priority": 5,
         "parameters": {"base_url": "https://a.exemplo", "path": "/store/", "expires_at": 99, "token": "t1"}},
        {"url_format": "{base_url}/{novidade}{path}", "priority": 9,
         "parameters": {"base_url": "https://c.exemplo", "path": "/store"}},
    ]});
    Mock::given(path("/products/7/secure_link"))
        .and(header("authorization", "Bearer segredo"))
        .respond_with(ResponseTemplate::new(200).set_body_json(answer))
        .mount(&server)
        .await;
    let http = http_client().unwrap();
    let found = release::servers(&http, &server.uri(), "segredo", "7")
        .await
        .unwrap();
    assert_eq!(
        found,
        [
            "https://a.exemplo/store/{pedaco}?nva=99&token=t1",
            "https://b.exemplo/token=t2/store/{pedaco}",
        ]
    );
    assert!(
        release::servers(&http, &server.uri(), "outro", "7")
            .await
            .is_err()
    );
}

#[test]
fn the_main_task_says_how_to_open() {
    let root = tempfile::TempDir::new().unwrap();
    let info = r#"{"playTasks":[
        {"type":"URLTask","link":"https://exemplo"},
        {"type":"FileTask","path":"config.exe"},
        {"type":"FileTask","isPrimary":true,"path":"DOSBOX\\dosbox.exe",
         "arguments":"-conf \"..\\jogo.conf\"","workingDir":"DOSBOX"}]}"#;
    let text = [b"\xEF\xBB\xBF", info.as_bytes()].concat();
    std::fs::write(root.path().join("goggame-7.info"), text).unwrap();
    let start = release::start(root.path(), "7").unwrap();
    assert_eq!(start.exe, "DOSBOX\\dosbox.exe");
    assert_eq!(start.arguments, "-conf \"..\\jogo.conf\"");
    assert_eq!(start.folder, "DOSBOX");
    assert!(release::start(root.path(), "8").is_err());
}

/// O complemento comprado vem junto, dos servidores dele, e um endereço vencido é
/// trocado sem perder o que já foi baixado.
#[tokio::test(flavor = "multi_thread")]
async fn owned_addons_come_along_and_expired_links_are_renewed() {
    let server = MockServer::start().await;
    let (ours, addon, other) = ("a".repeat(32), "b".repeat(32), "c".repeat(32));
    let depot = |manifest: &str, product: &str| {
        json!({"manifest": manifest, "productId": product, "languages": ["*"],
               "size": 1, "compressedSize": 1})
    };
    let link = format!("{}/versao", server.uri());
    Mock::given(path("/products/7/os/windows/builds"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"items": [
            {"build_id": "1", "version_name": "1.0", "generation": 2, "link": link}]})))
        .mount(&server)
        .await;
    let meta = json!({"buildId": "1", "baseProductId": "7", "installDirectory": "Jogo",
        "depots": [depot(&ours, "7"), depot(&addon, "8"), depot(&other, "9")]});
    serve(&server, "/versao", zlib(&meta)).await;
    let (first, second) = (
        file("a.bin", &PIECES[..1], json!({})),
        file("b.bin", &PIECES[1..2], json!({})),
    );
    let extra = file("dlc.bin", &PIECES[2..], json!({}));
    for (hash, files) in [(&ours, vec![&first, &second]), (&addon, vec![&extra])] {
        let items: Vec<Value> = files
            .into_iter()
            .map(|file| {
                let mut item = serde_json::to_value(file).unwrap();
                item["type"] = "DepotFile".into();
                item
            })
            .collect();
        let at = format!("/content-system/v2/meta/{}", build::folded(hash));
        serve(&server, &at, zlib(&json!({"depot": {"items": items}}))).await;
    }
    // O primeiro endereço do jogo só entrega um dos pedaços; depois "vence".
    let place = |name: &str| {
        let parameters = json!({"base_url": server.uri(), "path": format!("/{name}")});
        ResponseTemplate::new(200).set_body_json(json!({"urls": [
            {"url_format": "{base_url}{path}", "parameters": parameters}]}))
    };
    Mock::given(path("/products/7/secure_link"))
        .respond_with(place("velho"))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    for (product, name) in [(7, "novo"), (8, "extra")] {
        Mock::given(path(format!("/products/{product}/secure_link")))
            .respond_with(place(name))
            .mount(&server)
            .await;
    }
    for (store, piece, times) in [("velho", 0, 1), ("novo", 1, 1), ("extra", 2, 1)] {
        let small = squeeze(PIECES[piece]);
        let at = format!("/{store}/{}", build::folded(&md5_of(&small)));
        Mock::given(path(at))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(small))
            .expect(times)
            .mount(&server)
            .await;
    }
    let late = format!("/velho/{}", build::folded(&md5_of(&squeeze(PIECES[1]))));
    Mock::given(path(late))
        .respond_with(ResponseTemplate::new(403))
        .mount(&server)
        .await;

    let root = tempfile::TempDir::new().unwrap();
    std::fs::create_dir(root.path().join("gog")).unwrap();
    let token = json!({"user_id": "42", "access_token": "a", "refresh_token": "r",
        "expires_at": Utc::now() + Duration::hours(1)});
    let saved = root.path().join("gog/42.json");
    std::fs::write(&saved, token.to_string()).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&saved, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    Mock::given(path("/user/data/games"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"owned": [7, 8]})))
        .mount(&server)
        .await;
    let accounts = Accounts::with_servers(root.path(), &server.uri(), &server.uri());
    let owned = accounts.owned("gog-42").await.unwrap();

    let http = http_client().unwrap();
    let bytes = release::fetch(&http, &server.uri(), &server.uri(), &owned, 7)
        .await
        .unwrap();
    let manifest = Manifest::parse(&bytes).unwrap();
    assert_eq!(
        (manifest.addons.as_slice(), manifest.files.len()),
        (&["8".to_owned()][..], 3)
    );
    let links = Links {
        accounts,
        account: "gog-42".into(),
        product: "7".into(),
        content: server.uri(),
    };
    let dir = root.path().join("Jogo");
    let options = Options {
        jobs: 1,
        retry_delay: std::time::Duration::ZERO,
        ..Options::default()
    };
    download::install(
        &http,
        &links,
        &manifest,
        &bytes,
        &dir.as_path().into(),
        &options,
        &|_| {},
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read(dir.join("b.bin")).unwrap(), PIECES[1]);
    assert_eq!(std::fs::read(dir.join("dlc.bin")).unwrap(), PIECES[2]);
}

#[tokio::test]
async fn achievements_come_with_the_state_of_the_account() {
    let server = MockServer::start().await;
    let item = |key: &str, visible: bool, date: Value| {
        json!({"achievement_key": key, "visible": visible, "name": key, "description": "d",
            "image_url_unlocked": "https://images.gog.com/a.jpg",
            "image_url_locked": "https://images.gog.com/b.jpg", "date_unlocked": date})
    };
    let list = json!({"total_count": 3, "items": [
        item("presa", true, Value::Null), item("secreta", false, Value::Null),
        item("solta", false, "2016-01-02T10:20:30+0000".into())]});
    Mock::given(path("/clients/7/users/42/achievements"))
        .and(header("authorization", "Bearer segredo"))
        .respond_with(ResponseTemplate::new(200).set_body_json(list))
        .mount(&server)
        .await;
    let http = http_client().unwrap();
    let found = achievements::fetch(&http, &server.uri(), "segredo", "gog-42", "7")
        .await
        .unwrap();
    assert_eq!(
        (found[0].name.as_str(), found[0].record.unlocked),
        ("solta", true)
    );
    assert!(found[0].record.date.is_some() && found[0].title == "solta");
    assert_eq!(found[1].title, "presa");
    assert_ne!(found[2].title, "secreta");
}
