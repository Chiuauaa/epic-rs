use std::{fs, path::Path};

use epic_rs::{
    api::{catalog::CatalogItem, saves::list},
    saves::{Rules, Saves, State},
};
use reqwest::Client;
use serde_json::{Value, json};
use tempfile::TempDir;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{header, path},
};

use epic_rs::{
    download::chunk as format,
    manifest::{Guid, Manifest, sha1},
    pack::{Label, pack},
    saves::Owner,
};

fn rules(include: &str, exclude: &str) -> Rules {
    Rules {
        folder: "{AppData}/../LocalLow/Jogo/".into(),
        include: include.into(),
        exclude: exclude.into(),
        mac_folder: String::new(),
        max_size_mb: None,
    }
}

fn blob(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:03}")).collect()
}

/// Chunk sem compressão com o conteúdo dado.
fn chunk(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for value in [0xB1FE_3AA2, 2, 62, data.len() as u32, 1, 2, 3, 4] {
        out.extend(u32::to_le_bytes(value));
    }
    out.extend(9u64.to_le_bytes());
    out.push(0);
    out.extend(sha1(data));
    out.push(2);
    out.extend(data);
    out
}

struct Cloud {
    server: MockServer,
    files: Value,
}

impl Cloud {
    /// Nuvem com uma versão, cujos arquivos dividem um chunk.
    async fn with(version: &str, saves: &[(&str, &str)]) -> Self {
        let server = MockServer::start().await;
        let id = "00000001000000020000000300000004";
        let mut data = Vec::new();
        let mut files = Vec::new();
        for (name, content) in saves {
            files.push(json!({
                "Filename": name,
                "FileHash": blob(&sha1(content.as_bytes())),
                "FileChunkParts": [{
                    "Guid": id,
                    "Offset": blob(&(data.len() as u32).to_le_bytes()),
                    "Size": blob(&(content.len() as u32).to_le_bytes()),
                }]
            }));
            data.extend(content.as_bytes());
        }
        let manifest = json!({
            "ManifestFileVersion": "017000000000",
            "AppNameString": "a", "BuildVersionString": version,
            "FileManifestList": files,
            "ChunkHashList": {id: blob(&9u64.to_le_bytes())},
            "ChunkShaList": {id: hex::encode(sha1(&data))},
            "DataGroupList": {id: "005"},
            "ChunkFilesizeList": {id: blob(&100u64.to_le_bytes())}
        });
        for (url, body) in [
            ("/m", manifest.to_string().into_bytes()),
            ("/c", chunk(&data)),
        ] {
            Mock::given(path(url))
                .respond_with(ResponseTemplate::new(200).set_body_bytes(body))
                .mount(&server)
                .await;
        }
        let root = "savesync/conta/App";
        let files = json!({
            format!("{root}/manifests/{version}.manifest"):
                {"readLink": format!("{}/m", server.uri())},
            format!("{root}/manifests/2001.01.01-00.00.00.manifest"):
                {"readLink": format!("{}/velho", server.uri())},
            format!("{root}/ChunksV4/05/0000000000000009_{id}.chunk"):
                {"readLink": format!("{}/c", server.uri())},
        });
        Self { server, files }
    }

    async fn list(&self) -> epic_rs::api::saves::CloudFiles {
        Mock::given(path("/api/v1/access/egstore/savesync/conta/App/"))
            .and(header("authorization", "Bearer segredo"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"files": self.files})))
            .mount(&self.server)
            .await;
        list(
            &Client::new(),
            "segredo",
            &self.server.uri(),
            "conta",
            "App",
        )
        .await
        .unwrap()
    }
}

/// Pasta do Proton e dos saves.
fn setup(root: &TempDir, mut rules: Rules) -> (Saves, std::path::PathBuf) {
    let prefix = root.path().join("conta");
    let mut folder = prefix.join("drive_c/users/steamuser/AppData/LocalLow/Jogo");
    if cfg!(windows) {
        // Sem tocar na pasta de verdade do usuário.
        rules.folder = "{InstallDir}/conta/Jogo".into();
        folder = prefix.join("Jogo");
    }
    fs::create_dir_all(folder.parent().unwrap()).unwrap();
    let saves = Saves::new(rules, &prefix, root.path(), "conta").unwrap();
    assert_eq!(saves.folder(), folder);
    (saves, folder)
}

fn read(folder: &Path, name: &str) -> String {
    fs::read_to_string(folder.join(name)).unwrap()
}

#[tokio::test]
async fn restores_then_follows_the_cloud() {
    let root = TempDir::new().unwrap();
    let (saves, folder) = setup(&root, rules("", ""));
    let http = Client::new();
    let first = Cloud::with(
        "2020.01.01-00.00.00",
        &[("a.sav", "um"), ("s/b.sav", "dois")],
    )
    .await;
    let first = first.list().await;
    assert_eq!(
        saves.compare(&http, &first).await.unwrap(),
        State::CloudNewer
    );
    assert_eq!(saves.download(&http, &first).await.unwrap(), None);
    assert_eq!(
        (read(&folder, "a.sav"), read(&folder, "s/b.sav")),
        ("um".into(), "dois".into())
    );
    assert_eq!(saves.compare(&http, &first).await.unwrap(), State::UpToDate);

    // Outro PC avançou `a` e apagou `b`.
    let second = Cloud::with("2021.01.01-00.00.00", &[("A.SAV", "novo")]).await;
    let second = second.list().await;
    assert_eq!(
        saves.compare(&http, &second).await.unwrap(),
        State::CloudNewer
    );
    let backup = saves.download(&http, &second).await.unwrap().unwrap();
    assert_eq!(read(&folder, "a.sav"), "novo");
    assert!(!folder.join("s/b.sav").exists());
    assert_eq!(
        (read(&backup, "a.sav"), read(&backup, "s/b.sav")),
        ("um".into(), "dois".into())
    );
    assert_eq!(
        saves.compare(&http, &second).await.unwrap(),
        State::UpToDate
    );

    // Jogou neste PC.
    fs::write(folder.join("a.sav"), "progresso").unwrap();
    saves.settle().unwrap();
    assert_eq!(
        saves.compare(&http, &second).await.unwrap(),
        State::LocalNewer
    );
    let third = Cloud::with("2022.01.01-00.00.00", &[("a.sav", "outro")]).await;
    assert_eq!(
        saves.compare(&http, &third.list().await).await.unwrap(),
        State::Conflict
    );
    assert_eq!(read(&folder, "a.sav"), "progresso");
}

#[tokio::test]
async fn unknown_local_saves_are_never_assumed_old() {
    let root = TempDir::new().unwrap();
    let (saves, folder) = setup(&root, rules("", ""));
    fs::create_dir_all(&folder).unwrap();
    let http = Client::new();
    let cloud = Cloud::with("2020.01.01-00.00.00", &[("a.sav", "um")]).await;
    let cloud = cloud.list().await;
    // Iguais por acaso, por exemplo copiados à mão.
    fs::write(folder.join("a.sav"), "um").unwrap();
    assert_eq!(saves.compare(&http, &cloud).await.unwrap(), State::UpToDate);

    let other = TempDir::new().unwrap();
    let (saves, folder) = setup(&other, rules("", ""));
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("slot2.sav"), "meu").unwrap();
    assert_eq!(saves.compare(&http, &cloud).await.unwrap(), State::Conflict);
    // Baixar a pedido guarda uma cópia e não apaga o que a nuvem desconhece.
    let backup = saves.download(&http, &cloud).await.unwrap().unwrap();
    assert_eq!(read(&backup, "slot2.sav"), "meu");
    assert_eq!(read(&folder, "slot2.sav"), "meu");
}

#[tokio::test]
async fn damaged_cloud_save_changes_nothing() {
    let root = TempDir::new().unwrap();
    let (saves, folder) = setup(&root, rules("", ""));
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("a.sav"), "meu").unwrap();
    let cloud = Cloud::with("2020.01.01-00.00.00", &[("a.sav", "um")]).await;
    cloud.server.reset().await;
    let manifest = Cloud::with("2020.01.01-00.00.00", &[("a.sav", "um")]).await;
    let mut files = manifest.files.clone();
    let key = files
        .as_object()
        .unwrap()
        .keys()
        .find(|key| key.ends_with(".chunk"))
        .unwrap()
        .clone();
    files[&key]["readLink"] = format!("{}/ruim", cloud.server.uri()).into();
    Mock::given(path("/ruim"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(chunk(b"xx")))
        .mount(&cloud.server)
        .await;
    let broken = Cloud { files, ..cloud };
    let files = broken.list().await;
    assert!(saves.download(&Client::new(), &files).await.is_err());
    assert_eq!(read(&folder, "a.sav"), "meu");
    assert_eq!(
        fs::read_dir(root.path()).unwrap().count(),
        1,
        "cópia desnecessária"
    );
}

#[tokio::test]
async fn include_and_exclude_lists_limit_what_counts() {
    let root = TempDir::new().unwrap();
    let (saves, folder) = setup(&root, rules("Saves/, *.dat, savegame*", "backup_*"));
    let cloud = Cloud::with("2020.01.01-00.00.00", &[("x.dat", "um")]).await;
    let cloud = cloud.list().await;
    let http = Client::new();
    fs::create_dir_all(folder.join("logs")).unwrap();
    for ignored in ["log.txt", "logs/Saves", "backup_1.dat"] {
        fs::write(folder.join(ignored), "lixo").unwrap();
        // Nada disso é save: a pasta conta como vazia.
        assert_eq!(
            saves.compare(&http, &cloud).await.unwrap(),
            State::CloudNewer,
            "{ignored}"
        );
    }
    for save in ["saves/1.bin", "y.DAT", "savegame1/mapa.xml"] {
        let file = folder.join(save);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "meu").unwrap();
        assert_eq!(
            saves.compare(&http, &cloud).await.unwrap(),
            State::Conflict,
            "{save}"
        );
        fs::remove_file(file).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn resolves_folders_declared_by_games() {
    use epic_rs::saves::resolve_folder;

    let root = TempDir::new().unwrap();
    let prefix = root.path().join("p");
    let profile = prefix.join("drive_c/users/steamuser");
    fs::create_dir_all(profile.join("AppData/LocalLow")).unwrap();
    let game = root.path().join("jogo");
    fs::create_dir_all(&game).unwrap();
    let resolve = |template| resolve_folder(template, &prefix, &game, "id1");
    for (template, expected) in [
        (
            "{appdata}/../locallow/T/{EpicID}/",
            "AppData/LocalLow/T/id1",
        ),
        ("{AppData}/CITW/Saved/", "AppData/Local/CITW/Saved"),
        ("{UserDir}/My Games/X_{EpicID}", "Documents/My Games/X_id1"),
        ("{UserSavedGames}/N/", "Saved Games/N"),
    ] {
        assert_eq!(resolve(template).unwrap(), profile.join(expected));
    }
    assert_eq!(resolve("{InstallDir}/Saves/").unwrap(), game.join("Saves"));
    for bad in [
        "{InstallDir}/../../x",
        "{InstallDir}/",
        "{UserDir}/",
        "{AppData}/../../../x",
        "{Outro}/x",
        "/etc",
        "",
    ] {
        assert!(resolve(bad).is_err(), "{bad:?}");
    }
    std::os::unix::fs::symlink("/etc", game.join("fora")).unwrap();
    assert!(resolve("{InstallDir}/fora/x").is_err());
}

#[test]
fn reads_rules_from_catalog() {
    let item = |attributes: Value| -> CatalogItem {
        serde_json::from_value(
            json!({"id": "i", "title": "t", "namespace": "n", "customAttributes": attributes}),
        )
        .unwrap()
    };
    assert_eq!(item(json!({})).save_rules(), None);
    let found = item(json!({
        "CloudSaveFolder": {"value": "{UserDir}/x"},
        "CloudIncludeList": {"value": "*.dat"}
    }));
    let found = found.save_rules().unwrap();
    assert_eq!(
        (found.folder.as_str(), found.include.as_str()),
        ("{UserDir}/x", "*.dat")
    );
}

/// Nuvem que guarda o que recebe. `lose` descarta em silêncio um tipo de arquivo.
struct Storage {
    server: MockServer,
    files: std::sync::Arc<std::sync::Mutex<std::collections::BTreeMap<String, Vec<u8>>>>,
}

impl Storage {
    async fn start(lose: &'static str) -> Self {
        let server = MockServer::start().await;
        let files = std::sync::Arc::new(std::sync::Mutex::new(std::collections::BTreeMap::<
            String,
            Vec<u8>,
        >::new()));
        let store = files.clone();
        let uri = server.uri();
        Mock::given(wiremock::matchers::any())
            .respond_with(move |request: &wiremock::Request| {
                let mut store = store.lock().unwrap();
                let path = request.url.path();
                let links = |names: Vec<String>, root: &str| {
                    let files: serde_json::Map<String, Value> = names
                        .into_iter()
                        .map(|name| {
                            let link = format!("{uri}/blob/{name}");
                            (
                                format!("{root}{name}"),
                                json!({"readLink": link, "writeLink": link}),
                            )
                        })
                        .collect();
                    ResponseTemplate::new(200).set_body_json(json!({"files": files}))
                };
                match (request.method.as_str(), path.strip_prefix("/blob/")) {
                    ("GET", None) => links(store.keys().cloned().collect(), "savesync/conta/App/"),
                    ("POST", None) => {
                        let body: Value = request.body_json().unwrap();
                        links(serde_json::from_value(body["files"].clone()).unwrap(), "")
                    }
                    ("PUT", Some(name)) => {
                        if lose.is_empty() || !name.ends_with(lose) {
                            store.insert(name.to_owned(), request.body.clone());
                        }
                        ResponseTemplate::new(200)
                    }
                    ("GET", Some(name)) => match store.get(name) {
                        Some(bytes) => ResponseTemplate::new(200).set_body_bytes(bytes.clone()),
                        None => ResponseTemplate::new(404),
                    },
                    _ => ResponseTemplate::new(405),
                }
            })
            .mount(&server)
            .await;
        Self { server, files }
    }

    async fn upload(&self, saves: &Saves) -> anyhow::Result<String> {
        saves
            .upload(
                &Client::new(),
                &Owner {
                    access_token: "segredo",
                    base: &self.server.uri(),
                    namespace: "ns",
                    catalog_item_id: "cat",
                    app_name: "App",
                    account_id: "conta",
                },
            )
            .await
    }

    async fn state(&self, saves: &Saves) -> State {
        let files = list(
            &Client::new(),
            "segredo",
            &self.server.uri(),
            "conta",
            "App",
        )
        .await;
        saves
            .compare(&Client::new(), &files.unwrap())
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn progress_travels_between_two_computers() {
    let cloud = Storage::start("").await;
    let (one, two) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    let (first, folder) = setup(&one, rules("", ""));
    assert_eq!(cloud.state(&first).await, State::NoCloud);
    assert!(
        cloud.upload(&first).await.is_err(),
        "enviou uma pasta vazia"
    );

    // Um save maior que um chunk, um vazio e um com acento.
    first.activate().unwrap();
    let big: Vec<u8> = (0..2_500_000u32)
        .map(|i| (i.wrapping_mul(i) >> 7) as u8)
        .collect();
    fs::create_dir_all(folder.join("fases")).unwrap();
    fs::write(folder.join("fases/ação.sav"), &big).unwrap();
    fs::write(folder.join("vazio"), "").unwrap();
    fs::write(folder.join("z.sav"), "fim").unwrap();
    first.settle().unwrap();
    assert_eq!(cloud.state(&first).await, State::LocalNewer);
    let version = cloud.upload(&first).await.unwrap();
    assert_eq!(cloud.state(&first).await, State::UpToDate);
    assert_eq!(cloud.files.lock().unwrap().len(), 4);

    let (second, other) = setup(&two, rules("", ""));
    assert_eq!(cloud.state(&second).await, State::CloudNewer);
    let files = list(
        &Client::new(),
        "segredo",
        &cloud.server.uri(),
        "conta",
        "App",
    )
    .await;
    second
        .download(&Client::new(), &files.unwrap())
        .await
        .unwrap();
    assert!(fs::read(other.join("fases/ação.sav")).unwrap() == big);
    assert_eq!(fs::read(other.join("vazio")).unwrap(), b"");

    // O nome da versão tem precisão de segundos.
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    fs::write(other.join("z.sav"), "mais").unwrap();
    second.settle().unwrap();
    assert_eq!(cloud.state(&second).await, State::LocalNewer);
    assert!(cloud.upload(&second).await.unwrap() > version);
    assert_eq!(cloud.state(&first).await, State::CloudNewer);
    // A versão anterior continua na nuvem.
    let kept = cloud.files.lock().unwrap();
    assert!(kept.contains_key(&format!("manifests/{version}.manifest")));
}

#[tokio::test]
async fn upload_that_did_not_arrive_is_not_trusted() {
    for lost in [".manifest", ".chunk"] {
        let cloud = Storage::start(lost).await;
        let root = TempDir::new().unwrap();
        let (saves, folder) = setup(&root, rules("", ""));
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("a.sav"), "meu").unwrap();
        assert!(cloud.upload(&saves).await.is_err(), "{lost}");
        assert!(!root.path().join("conta/epic-rs-saves.json").exists());
        assert_eq!(read(&folder, "a.sav"), "meu");
    }
}

#[tokio::test]
async fn folder_shared_by_two_accounts_is_never_sent_alone() {
    let cloud = Storage::start("").await;
    let root = TempDir::new().unwrap();
    let game = root.path().join("jogo");
    let prefix = root.path().join("prefixos/conta");
    fs::create_dir_all(&prefix).unwrap();
    fs::create_dir_all(game.join("Saves")).unwrap();
    fs::write(game.join("Saves/a"), "de quem?").unwrap();
    let rules = Rules {
        folder: "{InstallDir}/Saves/".into(),
        ..rules("", "")
    };
    let saves = Saves::new(rules, &prefix, &game, "conta").unwrap();
    if cfg!(unix) {
        assert_eq!(cloud.state(&saves).await, State::LocalNewer);
    }
    let other = root.path().join("prefixos/outra");
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join("system.reg"), "").unwrap();
    assert_eq!(cloud.state(&saves).await, State::Conflict);
}

/// Refaz os pacotes do launcher oficial e exige os mesmos bytes:
/// `EPIC_RS_CLOUD_COPY=<pasta savesync/conta> cargo test -- --ignored`.
#[test]
#[ignore = "precisa de uma cópia da nuvem"]
fn repacks_official_saves_identically() {
    let root = std::path::PathBuf::from(std::env::var("EPIC_RS_CLOUD_COPY").unwrap());
    let inflate = |bytes: &[u8]| {
        let mut out = Vec::new();
        std::io::Read::read_to_end(&mut flate2::read::ZlibDecoder::new(bytes), &mut out).unwrap();
        out
    };
    let mut count = 0;
    for app in fs::read_dir(root).unwrap() {
        let app = app.unwrap().path();
        for entry in fs::read_dir(app.join("manifests")).unwrap() {
            let bytes = fs::read(entry.unwrap().path()).unwrap();
            let manifest = Manifest::parse(&bytes).unwrap();
            assert_eq!(manifest.chunks.len(), 1);
            let info = &manifest.chunks[0];
            let path = app.join(format::path(manifest.version, info).unwrap());
            let Ok(original) = fs::read(&path) else {
                // A Epic já descartou os chunks de versões antigas.
                println!("sem chunk: {}", manifest.build_version);
                continue;
            };
            let data = format::open(&original, info).unwrap();
            let files: Vec<(String, Vec<u8>)> = manifest
                .files
                .iter()
                .map(|file| {
                    let part = &file.parts[0];
                    let start = part.offset as usize;
                    (
                        file.path.clone(),
                        data[start..start + part.size as usize].to_vec(),
                    )
                })
                .collect();
            let body = inflate(&bytes[41..]);
            let text = String::from_utf8_lossy(&body).into_owned();
            let folder = &text[text.find("CloudSaveFolder").unwrap()..];
            let mut fields = Vec::new();
            for value in folder.split('\0').filter(|text| text.contains('{')) {
                let name = if fields.is_empty() {
                    "CloudSaveFolder"
                } else {
                    "CloudSaveFolder_Mac"
                };
                fields.push((
                    name.to_owned(),
                    value[value.find('{').unwrap()..].to_owned(),
                ));
            }
            let label = Label {
                name: manifest.app_name.clone(),
                version: &manifest.build_version,
                fields: &fields,
            };
            let package = pack(&files, &label, || Ok(Guid(info.guid.0))).unwrap();
            let (new_info, new_chunk) = &package.chunks[0];
            assert_eq!(
                format::path(17, new_info).unwrap(),
                format::path(17, info).unwrap()
            );
            assert!(inflate(&new_chunk[66..]) == data);
            // Tudo menos o tamanho comprimido, que depende do compressor.
            assert_eq!(new_chunk[..12], original[..12]);
            assert_eq!(new_chunk[16..66], original[16..66]);
            let mut new_body = inflate(&package.manifest[41..]);
            let size = {
                let meta = u32::from_le_bytes(body[..4].try_into().unwrap()) as usize;
                let chunks = u32::from_le_bytes(body[meta..meta + 4].try_into().unwrap()) as usize;
                meta + chunks - 8
            };
            new_body[size..size + 8].copy_from_slice(&body[size..size + 8]);
            let different = (0..body.len().max(new_body.len()))
                .find(|&index| body.get(index) != new_body.get(index));
            if let Some(index) = different {
                let around = |body: &[u8]| {
                    let end = body.len().min(index + 24);
                    body[index.saturating_sub(24).min(end)..end].to_vec()
                };
                panic!(
                    "{}: byte {index} de {}/{}\noficial {:?}\nnosso   {:?}",
                    manifest.build_version,
                    body.len(),
                    new_body.len(),
                    around(&body),
                    around(&new_body)
                );
            }
            count += 1;
        }
    }
    println!("{count} pacotes idênticos");
    assert!(count > 0);
}

/// Responde às perguntas com a opção dada; `None` é não haver ninguém.
struct Person(Option<usize>);

impl epic_rs::ui::Ui for Person {
    fn note(&self, _: &str) {}
    fn warn(&self, _: &str) {}
    fn progress(&self, _: epic_rs::download::install::Progress) {}
    async fn choose(&self, question: epic_rs::ui::Question) -> anyhow::Result<usize> {
        assert_eq!(question.options.len(), 3);
        self.0.ok_or_else(|| anyhow::anyhow!("ninguém"))
    }
}

#[tokio::test]
async fn conflict_does_only_what_was_chosen() {
    // (escolha, abre o jogo?, save no PC, versões na nuvem)
    for (choice, opens, local, versions) in [
        (Some(0), true, "daqui", 2),
        (Some(1), true, "de lá", 1),
        (Some(2), false, "daqui", 1),
        (None, true, "daqui", 1),
    ] {
        let cloud = Storage::start("").await;
        let (one, two) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        let (there, folder) = setup(&one, rules("", ""));
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("a.sav"), "de lá").unwrap();
        cloud.upload(&there).await.unwrap();
        let (here, folder) = setup(&two, rules("", ""));
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("a.sav"), "daqui").unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;

        let owner = Owner {
            access_token: "segredo",
            base: &cloud.server.uri(),
            namespace: "ns",
            catalog_item_id: "cat",
            app_name: "App",
            account_id: "conta",
        };
        let result =
            epic_rs::actions::cloud::before_launch(&Person(choice), &Client::new(), &here, &owner)
                .await;
        assert_eq!(result.unwrap(), opens, "{choice:?}");
        assert_eq!(read(&folder, "a.sav"), local, "{choice:?}");
        let stored = cloud.files.lock().unwrap();
        let count = stored
            .keys()
            .filter(|name| name.ends_with(".manifest"))
            .count();
        assert_eq!(count, versions, "{choice:?}");
    }
}
